//! One live session: its state machine, its PTY loop, and its teardown.
//!
//! A session owns a child process, the two streams a reader resumes from, and
//! the watch/limit bookkeeping the manager asks about. The manager routes
//! calls here and owns the lifetime; this module owns what a session does.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::coding_conversation::{
    CodingAgentKind, CodingConversationInput, CodingConversationTurn, MAX_PROMPT_BYTES,
    parse_coding_conversation_turn,
};
use neha::coding_transcript::merge_stream_and_transcript;
use tokio::sync::Notify;

use crate::channel::{ProcessSignal, WatchReason};
use crate::local::coding_transcript::{TranscriptObservation, TranscriptTracker};

use super::*;

#[derive(Default)]
pub(super) struct SessionState {
    pub(super) stdout: Ring,
    pub(super) stderr: Ring,
    pub(super) stdout_closed: bool,
    pub(super) stderr_closed: bool,
    pub(super) exited: bool,
    pub(super) exit_code: Option<i32>,
    pub(super) signal: Option<i32>,
    /// The rendered terminal grid, for a session that runs on a terminal.
    ///
    /// It is updated with every chunk the terminal's pump reads, so a screen
    /// read never has to replay the retained stream.
    pub(super) terminal: Option<vt100::Parser>,
    /// When this session last produced output, for an unwatched idle limit.
    pub(super) last_output_at: Option<tokio::time::Instant>,
    /// Wall-clock timestamp of the latest output chunk, surfaced as live
    /// heartbeat recency in the coding conversation reader.
    pub(super) last_output_wall_at: Option<neha::time::Timestamp>,
    /// When this session's last one-shot watch was spent or fired.
    ///
    /// The unwatched idle limit counts from whichever came last, the output or
    /// the disarm: a session that was watched for the whole idle window has
    /// not been forgotten just because its watch fired.
    pub(super) watch_disarmed_at: Option<tokio::time::Instant>,
    /// Whether output arrived since the armed watch last compared its marker.
    ///
    /// Without this a watch would render the terminal (or hash the streams)
    /// ten times a second for as long as the session stays silent; only a new
    /// byte can change a marker.
    pub(super) watch_dirty: bool,
}

/// The opening standard input a session took before its first standard output.
///
/// A coding agent's stream protocol does not echo the instruction it was given
/// on standard input, so the session keeps the start of that input to show as
/// the turn's prompt. The capture is bounded, never rewrites what it already
/// kept, and closes as soon as the bound or standard output ends it; a startup
/// warning on standard error is not an answer and leaves it open.
#[derive(Default)]
pub(super) struct StdinHead {
    text: String,
    /// Whether the bound cut a write, so no later one belongs to the head.
    closed: bool,
}

impl StdinHead {
    pub(super) fn as_str(&self) -> &str {
        &self.text
    }

    /// Appends one write's opening bytes while the head is still open.
    fn capture(&mut self, text: &str) {
        if self.closed || text.is_empty() {
            return;
        }
        let remaining = MAX_PROMPT_BYTES.saturating_sub(self.text.len());
        if text.len() <= remaining {
            self.text.push_str(text);
            return;
        }
        let end = floor_char_boundary(text, remaining);
        self.text.push_str(&text[..end]);
        self.closed = true;
    }
}

/// How one session's input reaches its command.
pub(super) enum SessionInput {
    /// A pipe session's standard input.
    Pipe(tokio::process::ChildStdin),
    /// A terminal session's master.
    #[cfg(unix)]
    Terminal(Arc<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>),
    /// A Windows ConPTY session's input pipe.
    #[cfg(windows)]
    WindowsTerminal(Arc<std::fs::File>),
}

/// One live or finished managed session.
pub(super) struct Session {
    pub(super) id: String,
    pub(super) bot: String,
    pub(super) run: String,
    pub(super) command: String,
    /// The coding agent this session drives, recognized once at its start.
    ///
    /// Recognition is a property of the command and never changes, so the
    /// write path can skip capturing standard input for every other program.
    pub(super) agent: Option<CodingAgentKind>,
    /// The session's native transcript watermark and safe reader, when its
    /// command drives one of the recognized coding agents.
    pub(super) transcript: Option<TranscriptTracker>,
    /// The bounded opening standard input taken before the first standard
    /// output.
    pub(super) stdin_head: Mutex<StdinHead>,
    pub(super) pty: bool,
    /// Serializes one session's read and stop protocol.
    ///
    /// Claiming a cursor, taking the output snapshot, and committing the next
    /// cursor must happen as one step; concurrent frames must not interleave.
    pub(super) read_lock: tokio::sync::Mutex<()>,
    /// Serializes generating an answer and queueing it on the channel.
    ///
    /// The manager commits the next cursor before the daemon queues the reply;
    /// without this lock two in-flight answers could be queued in the opposite
    /// order, leaving the Space on a boundary the daemon has already passed.
    #[cfg(feature = "daemon")]
    pub(super) answer_lock: Arc<tokio::sync::Mutex<()>>,
    /// The process-group id a pipe session's interrupt signals.
    #[cfg(unix)]
    pub(super) pid: u32,
    /// Reads this session's leader identity for signal confirmation.
    #[cfg(target_os = "linux")]
    pub(super) identity: IdentityProbe,
    /// The leader's start time, so a reused process id is never signalled.
    #[cfg(target_os = "linux")]
    pub(super) start_time: Option<u64>,
    /// The leader's birth identity, for the platform with no `/proc`.
    #[cfg(target_os = "macos")]
    pub(super) birth: Option<(u64, u64)>,
    /// Whether this session may still signal its tree.
    ///
    /// The exit clears it: once the leader is reaped its process id, and the
    /// process group named after it, can belong to an unrelated process. Every
    /// later stop, cancel, or drop then sends no signal at all.
    pub(super) kill_armed: AtomicBool,
    /// When the oldest unanswered kill first asked.
    ///
    /// An identity the platform cannot read for longer than the stop grace is
    /// force-stopped by the pid the owner still holds, so a supervisor always
    /// ends and a shutdown can wait for it.
    #[cfg(unix)]
    pub(super) kill_asked: Mutex<Option<tokio::time::Instant>>,
    /// Whether the owner gave up naming the leader and killed it directly.
    ///
    /// The wait then stops asking for the identity: the leader was signalled
    /// while it was still this session's, and `wait` is what ends it.
    #[cfg(unix)]
    pub(super) forced: AtomicBool,
    /// When the owner last signalled the leader itself.
    ///
    /// A wait that cannot read the identity after this still knows the leader
    /// was signalled while it was this session's, so the plain `wait` ends it.
    #[cfg(unix)]
    pub(super) kill_sent: Mutex<Option<tokio::time::Instant>>,
    /// Whether the group sweep was skipped because the exit was not confirmed.
    pub(super) sweep_skipped: AtomicBool,
    /// Whether a kill is waiting for an identity the platform could not read.
    ///
    /// The task that holds the leader retries the kill until the platform
    /// answers or the leader ends, so no request to end the tree is lost.
    #[cfg(unix)]
    pub(super) kill_pending: AtomicBool,
    /// Wakes the task that holds the leader when a kill is pending.
    #[cfg(unix)]
    pub(super) retry_kill: Notify,
    /// A signal the owner has not delivered yet, with its answer.
    ///
    /// Only the task that owns the `Child` signals it, so an interrupt waits
    /// here for that task and is told whether the signal actually left.
    #[cfg(unix)]
    pub(super) signal_pending: Mutex<Option<SignalRequest>>,
    /// The ownership key of a background session; `None` for a Run-bound one.
    pub(super) owner_key: Option<String>,
    /// A short human-readable label a background session carries.
    pub(super) label: Option<String>,
    /// Whether the Space is woken when this background session exits.
    pub(super) notify_on_exit: bool,
    /// Where this session's events are published, whichever channel reads
    /// them.
    pub(super) hub: Arc<EventHub>,
    /// The longest a re-armed watch may stay armed on this session.
    pub(super) watch_max: Duration,
    /// The generation of the last watch armed here.
    pub(super) watch_seq: AtomicU64,
    /// Whether a watch is armed, so a pump can skip waking the supervisor.
    pub(super) watch_armed: AtomicBool,
    /// Wakes the supervisor when a watch was armed, spent, or output arrived.
    pub(super) watch_changed: Notify,
    /// The armed one-shot watch, if any.
    pub(super) watch: Mutex<Option<ActiveWatch>>,
    /// The Hosted Computer's lifetime limits for this session.
    pub(super) limits: Option<SessionLimits>,
    /// Why this Computer ended the session, when it did.
    pub(super) stop_reason: Mutex<Option<String>>,
    /// When this session's process exited, for background retention.
    pub(super) ended_at: Mutex<Option<tokio::time::Instant>>,
    /// Whether this session's start transaction is still unresolved.
    ///
    /// The exit event waits for it: a process that ended inside the start's
    /// own synchronous wait is already reported by the start's answer, and a
    /// duplicate wake would run the conversation twice.
    pub(super) start_pending: AtomicBool,
    /// Wakes the exit event once the start transaction resolved.
    pub(super) start_settled: Notify,
    /// Whether the start's own answer already carried this exit.
    pub(super) exit_delivered: AtomicBool,
    /// Whether this session's exit was recorded but its event not published.
    ///
    /// A sync landing in that window must tell the Space to wait for the real
    /// `ProcessEnded` snapshot instead of treating the session as vanished.
    pub(super) exit_pending: AtomicBool,
    /// Whether this session's start was rolled back without an answer.
    ///
    /// No Space ever learned this session's id, so its exit must not become an
    /// offline wake the next connection would replay for a session nobody can
    /// address.
    pub(super) discarded: AtomicBool,
    pub(super) state: Mutex<SessionState>,
    pub(super) notify: Notify,
    pub(super) input: tokio::sync::Mutex<Option<SessionInput>>,
    /// The cursors the last answer left the caller at, for eviction.
    pub(super) last_read: Mutex<Cursors>,
    /// The cursor the last request asked from, so a lost answer can be retried.
    pub(super) last_request: Mutex<Cursors>,
    /// The private files and fences this session's command needs while it
    /// runs. Their `Drop` removes them when the session ends.
    pub(super) _guards: Mutex<Option<crate::local::shell::SessionGuards>>,
    #[cfg(windows)]
    pub(super) job: Mutex<Option<neha_sandbox::win32::JobObject>>,
    /// The Windows ConPTY pseudo-console handle closed during teardown while
    /// the output pump drains.
    #[cfg(windows)]
    pub(super) pseudo_console: Mutex<Option<crate::local::pty_windows::WindowsPseudoConsole>>,
    /// The processes observed below the session's leader on a platform
    /// without a subreaper. The exit kills whatever the group signal missed.
    #[cfg(target_os = "macos")]
    pub(super) tree: Mutex<Option<neha_sandbox::darwin_process::Tree>>,
    pub(super) _pumps: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// How many pumps the readers started, recorded once they exist.
    ///
    /// `usize::MAX` means the readers have not registered yet: the supervisor
    /// starts with the session, so it must wait for this count rather than
    /// read an initial zero and close the streams on a fast exit.
    pub(super) pumps_expected: AtomicUsize,
    pub(super) pumps_done: AtomicUsize,
}

/// What one session's substantive change looks like to a watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WatchMarker {
    /// A terminal session's rendered screen hash.
    Screen(u64),
    /// A pipe session's two stream totals.
    ///
    /// The pair is compared as a pair: an XOR of the totals would call two
    /// different outputs the same marker.
    Streams(u64, u64),
}

/// One armed one-shot silence watch.
pub(super) struct ActiveWatch {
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
pub(super) struct SessionLimits {
    /// When the session must end whatever it does.
    pub(super) max_ttl_at: Option<tokio::time::Instant>,
    /// How long it may sit with no watch and no output.
    pub(super) unwatched_idle: Option<Duration>,
    /// When the session started, which the idle limit counts from before the
    /// first byte.
    pub(super) created_at: tokio::time::Instant,
}

/// The events a manager publishes while a channel may or may not be reading
/// them.
///
/// One hub per manager, so a session started on an earlier connection still
/// reports its exit after the next one attached.
pub(super) struct EventHub {
    pub(super) inner: Mutex<EventHubState>,
    /// A test's hold on one session's exit publish.
    #[cfg(test)]
    pub(super) exit_publish_pause: Mutex<Option<exit_publish_pause::Pause>>,
}

#[derive(Default)]
pub(super) struct EventHubState {
    /// The channel's forwarding task, while one is attached.
    pub(super) sink: Option<tokio::sync::mpsc::UnboundedSender<SessionEvent>>,
    /// Events published while nothing read them.
    pub(super) offline: VecDeque<SessionEvent>,
}

impl EventHub {
    pub(super) fn new() -> Self {
        Self {
            inner: Mutex::new(EventHubState::default()),
            #[cfg(test)]
            exit_publish_pause: Mutex::new(None),
        }
    }

    /// Records one event, either for the attached channel or for the next one.
    pub(super) fn publish(&self, event: SessionEvent) {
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
    pub(super) fn requeue(&self, events: Vec<SessionEvent>) {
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
    pub(super) fn has_pending_exit_event(&self, owner_key: &str, session: &str) -> bool {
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
    pub(super) fn attach(&self) -> tokio::sync::mpsc::UnboundedReceiver<SessionEvent> {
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
    pub(super) fn detach(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .sink = None;
    }
}

/// Keeps one event for the next channel, evicting the least valuable one.
pub(super) fn push_offline(queue: &mut VecDeque<SessionEvent>, event: SessionEvent) {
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
pub(super) fn push_offline_front(queue: &mut VecDeque<SessionEvent>, event: SessionEvent) {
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

/// Remembers one write's opening bytes while the session has produced no
/// standard output.
///
/// Only a recognized coding agent keeps a head: a program that reads its input
/// has no use for its opening keystrokes being retained. A startup warning on
/// standard error does not mean the prompt has been answered, so it leaves the
/// head open. The caller holds both guards, state before head, as the capture
/// and the conversation read both take them in that order.
fn capture_stdin_head(
    agent: Option<CodingAgentKind>,
    state: &SessionState,
    head: &mut StdinHead,
    text: &str,
) {
    if agent.is_none() || state.stdout.total > 0 {
        return;
    }
    head.capture(text);
}

/// The retained state one conversation turn is reduced from.
///
/// It owns copies of the two rings so the parse runs after the state lock is
/// released, and carries the bounded head the session captured before any
/// standard output.
struct ConversationSnapshot {
    stdin_head: String,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exited: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
    lost_bytes: u64,
    last_activity_at: Option<neha::time::Timestamp>,
}

impl ConversationSnapshot {
    fn from_state(state: &SessionState, stdin_head: String) -> Self {
        Self {
            stdin_head,
            stdout: state.stdout.retained(),
            stderr: state.stderr.retained(),
            exited: state.exited,
            exit_code: state.exit_code,
            signal: state.signal,
            // The parse drops the first stdout line when the ring evicted the
            // bytes before it. A stderr eviction says nothing about that line,
            // so counting both would throw away a whole reply that survived.
            lost_bytes: state.stdout.retained_start(),
            last_activity_at: state.last_output_wall_at,
        }
    }
}

/// Reduces one session's retained state to its coding agent's conversation.
///
/// Returns `None` when the command drives none of the recognized agents.
fn conversation_turn_from(
    command: &str,
    kind: CodingAgentKind,
    snapshot: &ConversationSnapshot,
) -> CodingConversationTurn {
    let input = CodingConversationInput {
        command,
        stdin_head: &snapshot.stdin_head,
        stdout: &snapshot.stdout,
        stderr: &snapshot.stderr,
        exit_code: snapshot.exit_code,
        signal: snapshot.signal,
        running: !snapshot.exited,
        lost_bytes: snapshot.lost_bytes,
        last_activity_at: snapshot.last_activity_at,
    };
    parse_coding_conversation_turn(kind, &input)
}

impl Session {
    /// Whether this session really belongs to one Run, rather than to an owner
    /// key.
    pub(super) fn is_background(&self) -> bool {
        self.owner_key.is_some()
    }

    /// Whether one request may address this session.
    ///
    /// The two identities never cross: a Run-bound session answers only its
    /// own Run, and a background session only the owner key that started it.
    pub(super) fn accepts(&self, owner: SessionOwner<'_>) -> bool {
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
    pub(super) fn settle_start(&self) {
        self.start_pending.store(false, Ordering::SeqCst);
        self.start_settled.notify_waiters();
    }

    /// Marks that the start's own answer already delivered this exit.
    pub(super) fn settle_start_exited(&self) {
        self.exit_delivered.store(true, Ordering::SeqCst);
        self.settle_start();
    }

    /// Marks this session as one no Space ever learned about.
    ///
    /// A rolled-back start ends its process, but the exit is not news: nothing
    /// can read the session's output and the next connection would only be
    /// woken for an id it cannot address. Fencing it here, before the kill, is
    /// what keeps the exit out of the offline queue.
    pub(super) fn discard(&self) {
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
    pub(super) fn push(&self, stream: Stream, bytes: &[u8]) {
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
            state.last_output_wall_at = Some(neha::time::Timestamp::now());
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

    pub(super) fn close_stream(&self, stream: Stream) {
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            match stream {
                Stream::Stdout => {
                    state.stdout_closed = true;
                    state.stdout.finish_spill();
                }
                Stream::Stderr => {
                    state.stderr_closed = true;
                    state.stderr.finish_spill();
                }
            }
        }
        self.notify.notify_waiters();
    }

    pub(super) fn has_output(&self, cursors: Cursors) -> bool {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.stdout.total > cursors.stdout || state.stderr.total > cursors.stderr
    }

    pub(super) fn exited(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .exited
    }

    /// Records how far one answer moved the caller.
    pub(super) fn remember_read(&self, cursors: Cursors) {
        if let Ok(mut last) = self.last_read.lock() {
            *last = cursors;
        }
    }

    /// Whether every byte this session produced has been answered.
    pub(super) fn fully_read(&self) -> bool {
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
    pub(super) fn check_read_cursors(&self, cursors: Cursors) -> Result<(), String> {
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
    pub(super) fn claim_read(&self, cursors: Cursors) -> Result<(), String> {
        self.check_read_cursors(cursors)?;
        let mut request = self
            .last_request
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *request = cursors;
        Ok(())
    }

    /// Builds one answer from the retained output and the process state.
    pub(super) fn reply(&self, cursors: Cursors) -> Result<ProcessReply, String> {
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
            conversation: None,
        })
    }

    /// Builds one stream answer for a person's inspect without claiming a
    /// cursor or moving the shared read boundary.
    ///
    /// A person watches the newest output, so the answer is each stream's
    /// tail rather than the oldest retained page: the window shows what the
    /// program is doing now, and `lost_bytes` still says how much older output
    /// the window does not show.
    pub(super) fn peek_reply(&self) -> Result<ProcessReply, String> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let (stdout_budget, stderr_budget) =
            snapshot_budgets(&state.stdout, &state.stderr, MAX_READ_BYTES);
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
            conversation: None,
            watch_id: None,
        })
    }

    /// Builds one screen answer without touching the stream cursors.
    ///
    /// A screen has no retained byte position: the caller asks to see what the
    /// terminal shows now, and a later stream read continues from the boundary
    /// it already had.
    pub(super) fn screen_reply(&self) -> Result<ProcessReply, String> {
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
            conversation: None,
            written: 0,
            note: None,
        })
    }

    /// Reads this session's retained state as its coding agent's conversation.
    ///
    /// The state lock is held only to copy the retained streams and the
    /// bounded standard-input head; the parse runs after it is released. A
    /// session whose command drives none of the recognized agents answers
    /// `Ok(None)`.
    pub(super) async fn conversation_turn(&self) -> Result<Option<CodingConversationTurn>, String> {
        let Some(kind) = self.agent else {
            return Ok(None);
        };
        let snapshot = self.conversation_snapshot();
        let running = !snapshot.exited;
        let stream = conversation_turn_from(&self.command, kind, &snapshot);
        let observation = match &self.transcript {
            Some(tracker) => tracker.observe(&stream, running).await,
            None => TranscriptObservation::default(),
        };
        Ok(Some(merge_stream_and_transcript(
            kind,
            &self.command,
            &snapshot.stdin_head,
            running,
            &stream,
            observation.slice.as_ref(),
            observation.last_activity_at,
        )))
    }

    /// Builds one conversation answer for a person's inspect without touching
    /// the stream cursors.
    ///
    /// Only a session driven by one of the recognized coding agents answers;
    /// any other session is refused with the reason the view cannot be shown.
    pub(super) async fn conversation_reply(&self) -> Result<ProcessReply, String> {
        let Some(kind) = self.agent else {
            return Err("this session does not run a recognized coding agent".to_owned());
        };
        let snapshot = self.conversation_snapshot();
        let running = !snapshot.exited;
        let stream = conversation_turn_from(&self.command, kind, &snapshot);
        let observation = match &self.transcript {
            Some(tracker) => tracker.observe(&stream, running).await,
            None => TranscriptObservation::default(),
        };
        let conversation = merge_stream_and_transcript(
            kind,
            &self.command,
            &snapshot.stdin_head,
            running,
            &stream,
            observation.slice.as_ref(),
            observation.last_activity_at,
        );
        Ok(ProcessReply {
            watch_id: None,
            session: self.id.clone(),
            stdout: Chunk::default(),
            stderr: Chunk::default(),
            exited: snapshot.exited,
            exit_code: snapshot.exit_code,
            signal: snapshot.signal,
            pty: self.pty,
            screen: None,
            conversation: Some(conversation),
            written: 0,
            note: None,
        })
    }

    /// Copies the state one conversation parse reads, under both locks.
    fn conversation_snapshot(&self) -> ConversationSnapshot {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let head = self
            .stdin_head
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        ConversationSnapshot::from_state(&state, head.as_str().to_owned())
    }

    /// Renders this session's terminal as logical lines.
    pub(super) fn screen_snapshot(&self) -> Result<ProcessScreen, String> {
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
    pub(super) fn snapshot_text(&self) -> String {
        if self.pty
            && let Ok(screen) = self.screen_snapshot()
        {
            return screen.content;
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let mut footer = String::new();
        if let Some(path) = state.stdout.spill_path() {
            footer.push_str(&format!("[full stdout: {path}]"));
        }
        if let Some(path) = state.stderr.spill_path() {
            if !footer.is_empty() {
                footer.push('\n');
            }
            footer.push_str(&format!("[full stderr: {path}]"));
        }
        let label_overhead = if state.stdout.total > 0 && state.stderr.total > 0 {
            "[stdout]\n\n[stderr]\n".len()
        } else {
            0
        };
        let footer_overhead = if footer.is_empty() {
            0
        } else {
            footer.len() + 1
        };
        let body_budget = MAX_READ_BYTES.saturating_sub(label_overhead + footer_overhead);
        let (stdout_budget, stderr_budget) =
            snapshot_budgets(&state.stdout, &state.stderr, body_budget);
        let stdout = decode_tail_lossy(&state.stdout.tail(stdout_budget));
        let stderr = decode_tail_lossy(&state.stderr.tail(stderr_budget));
        let mut text = match (stdout.is_empty(), stderr.is_empty()) {
            (true, true) => String::new(),
            (false, true) => stdout,
            (true, false) => stderr,
            // A labeled section keeps the two streams apart: without it a
            // stack trace would read as part of the program's normal output.
            (false, false) => format!("[stdout]\n{stdout}\n[stderr]\n{stderr}"),
        };
        if !footer.is_empty() {
            let max_body = MAX_READ_BYTES.saturating_sub(footer_overhead);
            if text.len() > max_body {
                text.truncate(floor_char_boundary(&text, max_body));
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&footer);
        }
        text
    }

    /// The marker one watch compares to see whether the session did anything.
    pub(super) fn watch_marker(&self) -> WatchMarker {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        Self::watch_marker_locked(&state)
    }

    /// The marker for a state snapshot the caller already locked.
    pub(super) fn watch_marker_locked(state: &SessionState) -> WatchMarker {
        match state.terminal.as_ref() {
            Some(terminal) => WatchMarker::Screen(render_screen(terminal.screen()).hash),
            None => WatchMarker::Streams(state.stdout.total, state.stderr.total),
        }
    }

    /// Arms a new one-shot watch, returning its generation.
    ///
    /// Re-arming replaces the old watch and spends its generation, so a late
    /// duplicate of an older watch can be ignored by the Space.
    pub(super) fn arm_watch(&self, idle: Duration, max_wait: Duration) -> Result<u64, String> {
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
    pub(super) fn update_watch(&self, update: WatchUpdate) -> Result<Option<u64>, String> {
        match update {
            WatchUpdate::Disarm => {
                self.spend_watch();
                Ok(None)
            }
            WatchUpdate::Arm(idle) => self.arm_watch(idle, self.watch_max).map(Some),
            WatchUpdate::ArmWithMax { idle, max_wait } => self.arm_watch(idle, max_wait).map(Some),
        }
    }

    /// Drops the armed watch without publishing anything for it.
    pub(super) fn spend_watch(&self) {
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
    pub(super) fn next_timer_deadline(&self) -> Option<tokio::time::Instant> {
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
    pub(super) fn watch_dirty(&self) -> bool {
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
    pub(super) fn unwatched_idle_deadline(
        &self,
        limits: SessionLimits,
    ) -> Option<tokio::time::Instant> {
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
    pub(super) fn service_limits(&self) {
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
    pub(super) fn service_watch(&self, now: tokio::time::Instant) -> Option<WatchFired> {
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
    pub(super) async fn write_text(&self, text: &str) -> Result<usize, String> {
        let mut guard = self.input.lock().await;
        let Some(input) = guard.as_mut() else {
            return Err("the session no longer accepts input".to_owned());
        };
        // Remember the opening input before the agent's first standard output
        // can close the window: a coding agent's stream protocol never echoes
        // the prompt, so this bounded copy is the only record of it. The state
        // is taken before the head, matching the conversation read's order.
        self.remember_stdin_head(text);
        let result = match input {
            SessionInput::Pipe(stdin) => {
                stdin.write_all(text.as_bytes()).await.map(|()| text.len())
            }
            #[cfg(unix)]
            SessionInput::Terminal(terminal) => write_terminal(terminal, text.as_bytes()).await,
            #[cfg(windows)]
            SessionInput::WindowsTerminal(terminal) => {
                let terminal = Arc::clone(terminal);
                let bytes = text.as_bytes().to_vec();
                tokio::task::spawn_blocking(move || {
                    use std::io::Write as _;
                    (&*terminal).write_all(&bytes).map(|()| bytes.len())
                })
                .await
                .map_err(|error| {
                    std::io::Error::other(format!("terminal write task failed: {error}"))
                })
                .and_then(|outcome| outcome)
            }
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

    /// Records one write's opening bytes until the first standard output or the
    /// bound.
    fn remember_stdin_head(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let mut head = self
            .stdin_head
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        capture_stdin_head(self.agent, &state, &mut head, text);
    }

    /// What this session knows about its leader right now.
    ///
    /// Every signal path asks this first. A recorded exit clears the arming
    /// flag, and the platform's identity check covers the window between the
    /// leader being reaped and the exit task running: a process id, and the
    /// process group named after it, can already belong to someone else. A
    /// platform that cannot answer says so instead of guessing: the caller
    /// then sends no signal and keeps the session armed.
    pub(super) fn leader(&self) -> Identity<()> {
        use neha_sandbox::Identity;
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
            match self.identity.read(self.pid) {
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
            neha_sandbox::darwin_process::presence(self.pid, birth)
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
    pub(super) fn require_live(&self) -> Result<(), String> {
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
    pub(super) async fn signal(&self, signal: ProcessSignal) -> Result<(), String> {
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
    pub(super) async fn interrupt(&self) -> Result<(), String> {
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
    pub(super) fn kill(&self) {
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
    pub(super) fn service_requests(&self) {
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
                            let outcome =
                                crate::local::process::signal_group(self.pid, request.signal)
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
                crate::local::process::kill_descendants(Some(self.pid));
                crate::local::process::kill_group(Some(self.pid));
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
    pub(super) fn signal_owned(&self) {
        if !self.kill_armed.load(Ordering::SeqCst) || self.exited() {
            return;
        }
        match self.leader() {
            Identity::Live(()) => {
                crate::local::process::kill_descendants(Some(self.pid));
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
    pub(super) fn has_pending(&self) -> bool {
        self.kill_pending.load(Ordering::SeqCst)
            || self
                .signal_pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_some()
    }

    /// Clears a pending kill: the platform answered.
    #[cfg(unix)]
    pub(super) fn settle_kill(&self) {
        self.kill_pending.store(false, Ordering::SeqCst);
    }

    /// Releases this session's permission to signal its tree.
    pub(super) fn disarm(&self) {
        self.kill_armed.store(false, Ordering::SeqCst);
    }

    /// Whether this session may still signal its tree, for the exit tests.
    #[cfg(test)]
    pub(super) fn is_armed(&self) -> bool {
        self.kill_armed.load(Ordering::SeqCst)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Writes one pipe's output into a session.
pub(super) async fn pump(mut reader: BoxedRead, session: Arc<Session>, stream: Stream) {
    let mut buffer = vec![0u8; 8192];
    #[cfg(windows)]
    let mut clixml = (stream == Stream::Stderr).then(crate::local::clixml::ClixmlDecoder::new);
    #[cfg(windows)]
    let mut decoded = Vec::new();
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => {
                #[cfg(windows)]
                if let Some(decoder) = clixml.as_mut() {
                    decoded.clear();
                    decoder.push(&buffer[..count], &mut decoded);
                    if !decoded.is_empty() {
                        session.push(stream, &decoded);
                    }
                    continue;
                }
                session.push(stream, &buffer[..count]);
            }
            Err(_) => break,
        }
    }
    #[cfg(windows)]
    if let Some(decoder) = clixml {
        decoded.clear();
        decoder.finish(&mut decoded);
        if !decoded.is_empty() {
            session.push(stream, &decoded);
        }
    }
    session.close_stream(stream);
    session.pumps_done.fetch_add(1, Ordering::SeqCst);
    session.notify.notify_waiters();
}

/// Reads one terminal master until the terminal ends.
#[cfg(unix)]
#[allow(unsafe_code)]
pub(super) async fn pump_terminal(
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

/// Reads one Windows ConPTY output pipe until EOF or `ERROR_BROKEN_PIPE`.
///
/// Unlike pipe stderr, ConPTY combines output into one raw VT stream fed
/// directly into the session's `vt100::Parser`, skipping `ClixmlDecoder`.
#[cfg(windows)]
pub(super) async fn pump_windows_terminal(reader: std::fs::File, session: Arc<Session>) {
    // Hold only a weak reference inside `spawn_blocking`: `Session` owns the
    // `WindowsPseudoConsole`, so holding a strong `Arc<Session>` inside the
    // blocking read loop would prevent `Session::drop` from calling
    // `ClosePseudoConsole` (and unblocking `reader.read`) if the async tasks
    // are dropped during runtime shutdown.
    let reader_session = Arc::downgrade(&session);
    let _ = tokio::task::spawn_blocking(move || {
        use std::io::Read as _;

        let mut reader = reader;
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    let Some(live) = reader_session.upgrade() else {
                        break;
                    };
                    live.push(Stream::Stdout, &buffer[..count]);
                }
            }
        }
    })
    .await;
    session.close_stream(Stream::Stdout);
    session.pumps_done.fetch_add(1, Ordering::SeqCst);
    session.notify.notify_waiters();
}

/// Writes bytes to one terminal master, waiting for the terminal to accept them.
#[cfg(unix)]
#[allow(unsafe_code)]
pub(super) async fn write_terminal(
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
pub(super) async fn finish(
    session: Arc<Session>,
    wait: crate::local::shell::SessionWait,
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
            crate::local::shell::SessionWait::Child(mut child) => {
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
            crate::local::shell::SessionWait::WindowsHandle(handle) => {
                tokio::task::spawn_blocking(move || {
                    crate::local::pty_windows::wait_process_handle(handle)
                })
                .await
                .map_err(|error| {
                    std::io::Error::other(format!("process wait task failed: {error}"))
                })
                .and_then(|outcome| outcome)
            }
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
        // Release the ConPTY input pipe before closing the pseudo-console.
        let _ = session.input.lock().await.take();
        let pseudo_console = session
            .pseudo_console
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(pseudo_console) = pseudo_console {
            // `ClosePseudoConsole` flushes remaining output into `pty_out_write`
            // and can block until `pump_windows_terminal` drains `pty_out_read`.
            // Running it in `spawn_blocking` while the pump runs prevents
            // deadlocks and delivers EOF / `ERROR_BROKEN_PIPE` to the pump.
            let _ = tokio::task::spawn_blocking(move || {
                pseudo_console.close();
            })
            .await;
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
    #[cfg(windows)]
    {
        // Re-clear `session.input` after disarming so a fast-exiting ConPTY
        // child that raced ahead of `manager::start` never leaves its write
        // pipe attached until eviction.
        let _ = session.input.lock().await.take();
    }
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
        if let Some(transcript) = &session.transcript {
            transcript.mark_ended();
        }
        // A pump that missed the drain grace is still reading a descriptor a
        // descendant keeps open. No more of its output may join the session
        // after this point, and a reader that reaches the retained end must
        // see the stream as ended.
        state.stdout_closed = true;
        state.stderr_closed = true;
        state.stdout.finish_spill();
        state.stderr.finish_spill();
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
    session.hub.pause_before_exit_publish(&session.id).await;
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
#[allow(unsafe_code)]
pub(super) async fn end_group_before_reap(
    session: &Arc<Session>,
    mut child: tokio::process::Child,
    mut tree: Option<&mut neha_sandbox::darwin_process::Tree>,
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
    while !neha_sandbox::darwin_process::exited_unreaped(pid) {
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
#[allow(unsafe_code)]
pub(super) async fn end_group_before_reap(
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
        crate::local::process::kill_group(Some(pid));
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
pub(super) async fn watch_pidfd(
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

impl Session {
    /// Describes this session for a listing.
    pub(super) fn info(&self) -> ProcessInfo {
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

#[cfg(test)]
mod tests {
    use super::*;
    use neha::coding_conversation::{CodingTurnStatus, detect_coding_agent_command};

    const DSH_RUNNING: &str = concat!(
        "{\"type\":\"session\",\"session\":{\"sessionId\":\"session-abc\"}}\n",
        "{\"type\":\"text\",\"text\":\"I will check the paste handler.\"}\n",
        "{\"type\":\"tool_call\",\"tool\":\"read_file\"}\n",
    );

    const DSH_COMPLETED: &str = concat!(
        "{\"type\":\"session\",\"session\":{\"sessionId\":\"session-abc\"}}\n",
        "{\"type\":\"text\",\"text\":\"I will check the paste handler.\"}\n",
        "{\"type\":\"tool_call\",\"tool\":\"read_file\"}\n",
        "{\"type\":\"tool_result\",\"tool\":\"read_file\",\"output\":\"...\"}\n",
        "{\"type\":\"text\",\"text\":\"The root cause is the CSP img-src rule; fixed.\"}\n",
        "{\"type\":\"final\",\"sessionId\":\"session-abc\",\"reason\":{\"kind\":\"completed\"}}\n",
    );

    const DSH_COMMAND: &str = "dsh --profile headless --json \"fix it\"";

    #[test]
    fn a_dsh_session_reduces_to_its_conversation_turn() {
        let mut state = SessionState::default();
        state.stdout.push(DSH_COMPLETED.as_bytes());
        state.exited = true;
        state.exit_code = Some(0);
        let snapshot = ConversationSnapshot::from_state(&state, "fix it".to_owned());
        let kind = detect_coding_agent_command(DSH_COMMAND).expect("a dsh command is an agent");
        let turn = conversation_turn_from(DSH_COMMAND, kind, &snapshot);
        assert_eq!(turn.agent_session_id.as_deref(), Some("session-abc"));
        assert_eq!(turn.prompt.as_deref(), Some("fix it"));
        assert_eq!(
            turn.replies,
            vec![
                "I will check the paste handler.".to_owned(),
                "The root cause is the CSP img-src rule; fixed.".to_owned(),
            ]
        );
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.live_status, None);
    }

    #[test]
    fn a_running_dsh_session_reports_what_it_is_doing() {
        let mut state = SessionState::default();
        state.stdout.push(DSH_RUNNING.as_bytes());
        let snapshot = ConversationSnapshot::from_state(&state, "fix it".to_owned());
        let kind = detect_coding_agent_command(DSH_COMMAND).expect("a dsh command is an agent");
        let turn = conversation_turn_from(DSH_COMMAND, kind, &snapshot);
        assert_eq!(turn.status, CodingTurnStatus::Running);
        assert_eq!(
            turn.live_status,
            Some(neha::coding_conversation::CodingLiveStatus::Reading)
        );
    }

    #[test]
    fn a_non_coding_command_has_no_conversation() {
        assert_eq!(detect_coding_agent_command("sh -c 'echo hi'"), None);
    }

    #[test]
    fn a_session_keeps_only_the_stdin_head_before_its_first_stdout() {
        let mut state = SessionState::default();
        let mut head = StdinHead::default();
        capture_stdin_head(Some(CodingAgentKind::Dsh), &state, &mut head, "fix it");
        assert_eq!(head.as_str(), "fix it");
        // A startup warning on standard error is not an answer: the prompt is
        // still on its way through standard input.
        state.stderr.push(b"warning\n");
        capture_stdin_head(Some(CodingAgentKind::Dsh), &state, &mut head, " and more");
        assert_eq!(head.as_str(), "fix it and more");
        state.stdout.push(b"{\"type\":\"text\"}\n");
        capture_stdin_head(Some(CodingAgentKind::Dsh), &state, &mut head, "ignored");
        assert_eq!(head.as_str(), "fix it and more");

        let state = SessionState::default();
        let mut head = StdinHead::default();
        capture_stdin_head(None, &state, &mut head, "ignored");
        assert_eq!(head.as_str(), "", "a non-coding session keeps no head");
    }

    #[test]
    fn a_stdin_head_stops_at_four_kibibytes_on_a_character_boundary() {
        let state = SessionState::default();
        let mut head = StdinHead::default();
        let kind = Some(CodingAgentKind::Dsh);
        capture_stdin_head(kind, &state, &mut head, &"a".repeat(MAX_PROMPT_BYTES - 1));
        capture_stdin_head(kind, &state, &mut head, "é");
        assert_eq!(
            head.as_str().len(),
            MAX_PROMPT_BYTES - 1,
            "a multi-byte character is never split"
        );
        capture_stdin_head(kind, &state, &mut head, "tail");
        assert_eq!(
            head.as_str().len(),
            MAX_PROMPT_BYTES - 1,
            "a cut head takes no later write"
        );

        let mut head = StdinHead::default();
        capture_stdin_head(kind, &state, &mut head, &"b".repeat(MAX_PROMPT_BYTES + 100));
        assert_eq!(head.as_str().len(), MAX_PROMPT_BYTES);
    }
}
