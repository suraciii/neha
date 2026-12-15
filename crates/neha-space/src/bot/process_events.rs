//! Turning background process events into durable state and wakes.
//!
//! A background process outlives the Run and the channel that started it. The
//! Computer reports its exit and its one-shot silence watches on the channel or,
//! for a Computer this Space runs in its own process, on the manager's event
//! stream. Both arrive here, and every answer runs outside the WebSocket read
//! loop: the loop only queues one bounded event per Computer, so a slow record
//! or Vault write can never stall a heartbeat or an action result.
//!
//! The durable row is the authority. The in-memory [`ProcessSessions`] registry
//! carries the read windows a fresh Space needs to resume a stream, and the
//! sealed named secret carries the launch-time redaction rules. A restart
//! rehydrates both and then reconciles them against the Computer's
//! `DeviceFrame::ProcessSync`, which names the cursors the old Space stopped
//! reading at.
//!
//! [`ProcessSessions`]: crate::bot::process_sessions::ProcessSessions

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use neha::id::Id;
use neha::time::Timestamp;
use neha_computer::channel::PROCESS_BACKGROUND_VERSION;
use neha_computer::local::ProcessInfo;
use neha_computer::{HostFrame, SessionEnded, SessionEvent, SyncedProcessSession};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::bot::process_sessions::{EventPlane, LaunchSecrets, ProcessSessions};
use crate::bot::run::process_wake::{EndStage, WakeOutcome, has_final_output};
use crate::computer_link::ComputerLinks;
use crate::secrets::Secrets;
use crate::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

/// The most writes one Computer's event worker may have queued.
///
/// The read loop must never await a database write: a full queue drops soft
/// observations (a watch, a sync) and keeps the terminal exits that carry the
/// final state. Sixty-four events is far more than a healthy channel produces
/// between two reads of one Computer.
pub(crate) const EVENT_QUEUE: usize = 64;

/// The named-secret prefix one background process's launch rules use.
const LAUNCH_SECRET_PREFIX: &str = "bg_proc:";

/// Why a wake reports a background process a person stopped from a client.
///
/// The stop command marks the session before telling the Computer to end it;
/// the exit, reconnect sync, and calibration paths turn that mark into this
/// stop reason instead of reporting the Computer's kill signal as the cause.
pub(crate) const USER_STOPPED_REASON: &str = "stopped_by_user";

/// How long a reconciling end waits for the Computer's own exit notice before
/// it records an end the Computer could no longer report.
///
/// The calibration sweep and a reconnect sync can notice a session before its
/// `ProcessEnded` arrives, especially right after a scope stop removed it from
/// the Computer's registry. The Computer drains an exited session's streams
/// for two seconds (`DRAIN_GRACE`) before publishing its exit notice, and a
/// stop waits up to its own stop grace first, so the production grace covers
/// the ordinary drain and lets that notice win with its final snapshot and
/// user-stop reason. A truly lost notice still wakes shortly after. Tests may
/// shorten the wait through `ProcessSessions::set_reconcile_exit_grace`.
pub(crate) const RECONCILE_EXIT_GRACE: Duration = Duration::from_millis(3_000);

/// The most characters one stored command summary keeps.
pub(crate) const MAX_SUMMARY_CHARS: usize = 512;

/// The longest label the Space stores, matching the tool's own bound.
pub(crate) const MAX_LABEL_CHARS: usize = 64;

/// One event the WebSocket read loop hands its per-Computer worker.
pub(crate) enum PendingEvent {
    /// A session's process ended.
    Ended(SessionEnded),
    /// A one-shot silence watch fired.
    WatchFired(neha_computer::WatchFired),
    /// A reconnecting Computer listed the background sessions it holds.
    Sync(Vec<SyncedProcessSession>),
}

impl From<SessionEvent> for PendingEvent {
    fn from(event: SessionEvent) -> Self {
        match event {
            SessionEvent::Ended(ended) => Self::Ended(ended),
            SessionEvent::WatchFired(fired) => Self::WatchFired(fired),
        }
    }
}

/// Everything one event consumer needs to build the Run dependencies a wake
/// requires, held weakly so a consumer can never pin a closed Space.
///
/// A `RunDeps` owns the plane, the home lock, and the Model client. Storing one
/// in the session registry would make `sessions -> deps -> plane -> sessions`
/// a reference cycle that keeps the home lock forever; the weak parts upgrade
/// only while the Space is alive and fail closed after it closes.
#[derive(Clone)]
pub(crate) struct EventScope {
    plane: Weak<EventPlane>,
    home_lock: Weak<crate::home::HomeLock>,
    model: Weak<crate::model::ModelClient>,
    tool_timeout: std::time::Duration,
}

impl EventScope {
    /// Captures the weak parts of one Run dependency bundle.
    pub(crate) fn from_deps(deps: &crate::bot::run::RunDeps) -> Self {
        Self {
            plane: Arc::downgrade(&deps.plane),
            home_lock: Arc::downgrade(&deps._home_lock),
            model: Arc::downgrade(&deps.model),
            tool_timeout: deps.tool_timeout,
        }
    }

    /// Rebuilds the Run dependencies, when the Space they belong to still
    /// exists.
    pub(crate) fn upgrade(&self) -> Option<crate::bot::run::RunDeps> {
        Some(crate::bot::run::RunDeps {
            plane: self.plane.upgrade()?,
            _home_lock: self.home_lock.upgrade()?,
            model: self.model.upgrade()?,
            tool_timeout: self.tool_timeout,
        })
    }
}

/// The name one background process's launch rules are sealed under.
///
/// The name is derived from the Space-minted Computer and session ids only, so
/// a model cannot choose it, and it shares the Vault's master key, KEK
/// rotation, PostgreSQL RLS, and SQLite-to-PostgreSQL migration instead of
/// introducing a second encryption domain.
pub(crate) fn launch_secret_name(computer: Id, session: &str) -> String {
    format!("{LAUNCH_SECRET_PREFIX}{computer}:{session}")
}

/// Derives the deterministic ownership key of a background process.
///
/// The fields are the Conversation, the Group Thread it runs in (empty for a
/// Chat or a standalone Board), and the acting User. The model cannot choose
/// any of them, so it cannot address another User's background process even
/// when the same Bot serves both.
pub(crate) fn owner_key(chat: Id, thread: Option<Id>, acting: Id) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"neha-bg-proc\0");
    hasher.update(chat.to_string().as_bytes());
    hasher.update(b"\0");
    if let Some(thread) = thread {
        hasher.update(thread.to_string().as_bytes());
    }
    hasher.update(b"\0");
    hasher.update(acting.to_string().as_bytes());
    hex(&hasher.finalize())
}

/// Encodes bytes as lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Strips control and bidirectional-formatting characters from one stored
/// string.
///
/// A command line or label reaches other Users' clients in listings, so a
/// terminal escape or a bidi override must never travel with it. The bound is
/// measured in characters after cleaning, so a multi-byte label cannot exceed
/// what the tool documented. Surrounding whitespace is trimmed first: a label
/// of only spaces is empty, not a 64-character blank.
pub(crate) fn clean_text(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let mut cleaned = String::with_capacity(text.len().min(MAX_SUMMARY_CHARS));
    let mut count = 0;
    for character in text.chars() {
        if character.is_control() || is_bidi_control(character) {
            continue;
        }
        if count >= max_chars {
            break;
        }
        cleaned.push(character);
        count += 1;
    }
    cleaned
}

/// Whether one character is a Unicode bidirectional formatting control.
fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Returns the current Unix time in milliseconds, the record's column unit.
fn now_millis() -> i64 {
    Timestamp::now().as_microseconds() / 1_000
}

/// The launch rules as they are sealed at rest.
///
/// The fields are exactly [`LaunchSecrets`]'s; a separate wire shape keeps the
/// stored format from following an in-memory refactor.
#[derive(Serialize, Deserialize)]
struct StoredLaunchSecrets {
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    values: Vec<String>,
}

/// Seals one session's launch rules under its named secret.
pub(crate) async fn store_launch_secrets(
    secrets: &Secrets,
    computer: Id,
    session: &str,
    launch: &LaunchSecrets,
) -> Result<(), String> {
    let stored = StoredLaunchSecrets {
        token: launch.token.clone(),
        values: launch.values.clone(),
    };
    let bytes = serde_json::to_vec(&stored).map_err(|error| error.to_string())?;
    secrets
        .put_named_secret(&launch_secret_name(computer, session), &bytes)
        .await
        .map_err(|error| error.to_string())
}

/// Loads one session's launch rules, when they can still be read.
///
/// `None` is a fail-closed answer: the Space cannot name every value the
/// process holds, so its output must be withheld instead of answered.
pub(crate) async fn load_launch_secrets(
    secrets: &Secrets,
    computer: Id,
    session: &str,
) -> Option<Arc<LaunchSecrets>> {
    let text = secrets
        .get_named_secret(&launch_secret_name(computer, session))
        .await
        .ok()
        .flatten()?;
    let stored: StoredLaunchSecrets = serde_json::from_str(&text).ok()?;
    Some(Arc::new(LaunchSecrets {
        token: stored.token,
        values: stored.values,
    }))
}

/// Removes one session's sealed launch rules.
pub(crate) async fn delete_launch_secrets(secrets: &Secrets, computer: Id, session: &str) {
    if let Err(error) = secrets
        .delete_named_secret(&launch_secret_name(computer, session))
        .await
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.secret_delete_failed",
            computer = %computer,
            error = %error,
            "a background process's sealed launch rules could not be removed"
        );
    }
}

/// Starts one in-process manager's event consumer.
///
/// The manager belongs to a Computer this Space runs itself, so its events
/// have no channel to travel: this task is the channel. It ends when the
/// manager's hub is dropped (the Space is closing) or when the plane is gone.
pub(crate) fn spawn_in_process(
    scope: EventScope,
    computer: Id,
    mut events: UnboundedReceiver<SessionEvent>,
) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            handle(&scope, computer, event.into()).await;
        }
    });
}

/// Runs one Computer's serial event worker.
///
/// The WebSocket read loop owns this queue: it never awaits a database write,
/// only a bounded `try_send`. A queued event that belongs to a replaced
/// connection is dropped here, because its successor's `ProcessSync` has
/// already refreshed the durable state it would overwrite.
pub(crate) async fn run_computer_worker(
    scope: EventScope,
    computer: Id,
    generation: String,
    mut events: Receiver<PendingEvent>,
) {
    while let Some(event) = events.recv().await {
        let Some(deps) = scope.upgrade() else {
            return;
        };
        if !deps
            .plane
            .process_sessions()
            .is_current_generation(computer, &generation)
        {
            continue;
        }
        handle(&scope, computer, event).await;
    }
}

/// Applies one terminal exit the read loop could not queue.
///
/// The bounded queue keeps a slow record or Vault write from stalling the
/// Computer's socket. An exit is the one event whose loss would leave a
/// durable row running forever, so the read loop hands it here in a spawned
/// task instead of awaiting the write inline. The serial worker's ordering is
/// lost for this one event, which the durable row makes harmless: a duplicate
/// wake is deduplicated by its deterministic command id.
pub(crate) async fn apply_exit_off_queue(scope: EventScope, computer: Id, ended: SessionEnded) {
    if scope.upgrade().is_none() {
        return;
    }
    handle(&scope, computer, PendingEvent::Ended(ended)).await;
}

/// Applies one queued event.
///
/// Every branch is safe to repeat: the exit write keeps the first exit instant,
/// the watch update is idempotent, and the wake's command id is deterministic,
/// so a reconnect replay or a second worker cannot double-wake a Conversation.
pub(crate) async fn handle(scope: &EventScope, computer: Id, event: PendingEvent) {
    let Some(deps) = scope.upgrade() else {
        return;
    };
    match event {
        PendingEvent::Ended(ended) => on_ended(&deps, computer, ended).await,
        PendingEvent::WatchFired(fired) => on_watch_fired(&deps, computer, fired).await,
        PendingEvent::Sync(sessions) => on_sync(&deps, computer, sessions).await,
    }
}

/// Applies one session's exit: durable state, wake append, and cause settle
/// all under the per-session terminal gate.
async fn on_ended(deps: &crate::bot::run::RunDeps, computer: Id, ended: SessionEnded) {
    let plane = &deps.plane;
    // A Run-bound session's exit is answered by the Run's own read path; only
    // a background session outlives the Run that started it.
    let Some(owner_key) = ended.owner_key.as_deref() else {
        return;
    };
    let session = ended.session;
    let sessions = plane.process_sessions();
    let _gate = sessions.terminal_gate(computer, &session).await;
    if plane.is_closed() {
        return;
    }
    let row = match plane
        .store
        .background_process(computer, session.clone())
        .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!(
                target: "neha::process",
                event = "process.exit_read_failed",
                computer = %computer,
                error = %error,
                "a background process's durable row could not be read"
            );
            return;
        }
    };
    let Some(row) = row else {
        // The start answer has not registered the row yet. The registry
        // keeps the early exit, and the answer writes the row as already
        // exited.
        sessions.background_ended(computer, &session);
        return;
    };
    if row.owner_key != owner_key {
        // A frame naming another owner cannot address this row.
        return;
    }
    let already_exited = row.status == BackgroundProcessStatus::Exited;
    let mut backfilled = false;
    if row.status == BackgroundProcessStatus::Running {
        if let Err(error) = plane
            .store
            .mark_background_process_exited(
                computer,
                session.clone(),
                ended.exit_code,
                now_millis(),
            )
            .await
        {
            tracing::warn!(
                target: "neha::process",
                event = "process.exit_write_failed",
                computer = %computer,
                error = %error,
                "a background process's exit could not be recorded"
            );
        }
    } else if row.exit_code.is_none() && ended.exit_code.is_some() {
        // A reconciled end tombstoned the row without its exit code. The
        // Computer's late notice still fills it in (the update COALESCEs
        // the original exit instant) so clients and details stop showing
        // an unknown code.
        match plane
            .store
            .mark_background_process_exited(
                computer,
                session.clone(),
                ended.exit_code,
                now_millis(),
            )
            .await
        {
            Ok(()) => backfilled = true,
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    event = "process.exit_write_failed",
                    computer = %computer,
                    error = %error,
                    "a late background process exit code could not be recorded"
                );
            }
        }
    }
    sessions.background_ended(computer, &session);
    let acting_user_id = row.acting_user_id;
    let user_stopped = sessions.peek_user_stopped(computer, &session);
    let stop_reason = if user_stopped && ended.stop_reason.is_none() {
        Some(USER_STOPPED_REASON)
    } else {
        ended.stop_reason.as_deref()
    };
    if !already_exited || backfilled {
        plane
            .links
            .notify_background_changed(computer, Some(acting_user_id));
    }
    // A confirmed notice that arrives after the reconciler recorded the end
    // only earns another wake when it carries final output the reconciled
    // wake could not include. An empty or whitespace snapshot adds nothing
    // once a terminal wake is actually recorded: its exit code was backfilled
    // above and a second wake would repeat the end notice. If no terminal
    // wake was ever appended (for example the earlier append failed
    // transiently), or a recorded generic wake never reported a user-stop
    // mark that arrived after it, record the confirmed wake now instead of
    // consuming the stop mark with nothing reporting the cause.
    let settled = if already_exited && !has_final_output(ended.snapshot.as_deref()) {
        match crate::bot::run::process_wake::terminal_wake_recorded(plane, computer, &session).await
        {
            Ok(true) => {
                if user_stopped && !sessions.user_stop_reported(computer, &session) {
                    wake_ended(
                        deps,
                        computer,
                        &session,
                        ended.exit_code,
                        ended.signal.as_deref(),
                        stop_reason,
                        ended.snapshot.as_deref(),
                        EndStage::Confirmed,
                    )
                    .await
                } else {
                    true
                }
            }
            Ok(false) => {
                wake_ended(
                    deps,
                    computer,
                    &session,
                    ended.exit_code,
                    ended.signal.as_deref(),
                    stop_reason,
                    ended.snapshot.as_deref(),
                    EndStage::Confirmed,
                )
                .await
            }
            Err(_) => false,
        }
    } else {
        let stage = if already_exited {
            EndStage::LateOutput
        } else {
            EndStage::Confirmed
        };
        wake_ended(
            deps,
            computer,
            &session,
            ended.exit_code,
            ended.signal.as_deref(),
            stop_reason,
            ended.snapshot.as_deref(),
            stage,
        )
        .await
    };
    // Consume the mark only after the wake append settled: duplicate exit
    // notices that race this one wait on the gate and then see the cause the
    // first append used. A transient append failure keeps the mark so a replay
    // still reports the user stop instead of falling back to the Computer's
    // kill signal.
    if settled {
        sessions.take_user_stopped(computer, &session);
    }
}

/// Applies one fired silence watch.
async fn on_watch_fired(
    deps: &crate::bot::run::RunDeps,
    computer: Id,
    fired: neha_computer::WatchFired,
) {
    let plane = &deps.plane;
    let session = fired.session;
    let row = match plane
        .store
        .background_process(computer, session.clone())
        .await
    {
        Ok(Some(row)) => row,
        // A start's watch is armed before its answer writes the row, so a
        // short watch can fire while the answer is still in flight. Keep it
        // until the row exists; the start path flushes it.
        Ok(None) => {
            plane.process_sessions().note_early_watch(
                computer,
                &session,
                fired.watch_id,
                fired.reason,
                Some(fired.snapshot.as_str()),
            );
            // The start may have written its row between this query and the
            // buffering above: deliver now, or leave the notice for the
            // start's own flush. `take_early_watch` consumes it once.
            flush_early_watch_if_recorded(plane, computer, &session).await;
            return;
        }
        // An unknown session after a cascade is a duplicate.
        Err(_) => return,
    };
    if row.owner_key != fired.owner_key {
        return;
    }
    if let Some(bot) = crate::bot::run::process_wake::enqueue(
        plane,
        computer,
        &session,
        crate::bot::run::process_wake::WakeKind::WatchFired {
            watch_id: fired.watch_id,
            reason: fired.reason,
            snapshot: &fired.snapshot,
        },
    )
    .await
    .queued_bot()
    {
        wake_bot(deps, bot);
    }
    // The wake text was built from the row while its watch was still recorded,
    // so it can name the window that fired. The Computer spent the watch
    // before sending the frame, but a late frame can arrive after the Run
    // re-armed the session: clear only this exact generation so the newer
    // watch is never silently disarmed.
    if let Err(error) = plane
        .store
        .clear_background_process_watch(computer, session.clone(), fired.watch_id)
        .await
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.watch_write_failed",
            computer = %computer,
            error = %error,
            "a fired background watch could not be recorded"
        );
    }
    plane
        .links
        .notify_background_changed(computer, Some(row.acting_user_id));
}

/// Delivers a watch that fired before its start answer wrote the row.
///
/// Called once the background row exists. Clearing is conditional on the
/// recorded generation, then the wake is enqueued exactly as a live frame's
/// would be. A fired watch with no live Run dependencies stays spent: the
/// Computer disarmed it, and leaving the row armed would be a lie.
pub(crate) async fn flush_early_watch(plane: &EventPlane, computer: Id, session: &str) {
    let Some((watch_id, reason, snapshot)) =
        plane.process_sessions().take_early_watch(computer, session)
    else {
        return;
    };
    deliver_early_watch(plane, computer, session, watch_id, reason, snapshot).await;
}

/// Flushes a buffered watch only once its start answer has written the row.
///
/// The lookup and the buffering in `on_watch_fired` are not atomic, so a start
/// can insert and flush in between. This second look closes that window: when
/// the row exists the notice is delivered now; when it does not, the notice
/// stays for the start's flush.
pub(crate) async fn flush_early_watch_if_recorded(plane: &EventPlane, computer: Id, session: &str) {
    if let Ok(Some(_)) = plane
        .store
        .background_process(computer, session.to_owned())
        .await
    {
        flush_early_watch(plane, computer, session).await;
    }
}

/// Delivers one taken early watch and clears its spent generation.
async fn deliver_early_watch(
    plane: &EventPlane,
    computer: Id,
    session: &str,
    watch_id: u64,
    reason: neha_computer::WatchReason,
    snapshot: Option<String>,
) {
    let deps = plane
        .process_sessions()
        .event_scope()
        .and_then(|scope| scope.upgrade());
    if let Some(deps) = &deps
        && let Some(bot) = crate::bot::run::process_wake::enqueue(
            plane,
            computer,
            session,
            crate::bot::run::process_wake::WakeKind::WatchFired {
                watch_id,
                reason,
                snapshot: snapshot.as_deref().unwrap_or_default(),
            },
        )
        .await
        .queued_bot()
    {
        wake_bot(deps, bot);
    }
    // The wake text was built while the row still named its window; now the
    // spent generation is cleared, conditionally so a re-arm survives.
    if let Err(error) = plane
        .store
        .clear_background_process_watch(computer, session.to_owned(), watch_id)
        .await
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.watch_write_failed",
            computer = %computer,
            error = %error,
            "an early background watch could not be cleared"
        );
    }
    if let Ok(Some(row)) = plane
        .store
        .background_process(computer, session.to_owned())
        .await
    {
        plane
            .links
            .notify_background_changed(computer, Some(row.acting_user_id));
    }
}

/// Wakes one Bot's queue after a wake record was appended.
fn wake_bot(deps: &crate::bot::run::RunDeps, bot: Id) {
    deps.plane.runs.enqueue_deps(deps, bot);
}

/// Enqueues one terminal wake, when the process asked for one.
///
/// Returns whether the wake settled: recorded, already present, or
/// deliberately refused. A transient failure returns `false` so the caller
/// keeps a user-stop mark for a later notice to report.
#[allow(clippy::too_many_arguments)]
async fn wake_ended(
    deps: &crate::bot::run::RunDeps,
    computer: Id,
    session: &str,
    exit_code: Option<i32>,
    signal: Option<&str>,
    stop_reason: Option<&str>,
    snapshot: Option<&str>,
    stage: EndStage,
) -> bool {
    let plane = &deps.plane;
    let outcome = crate::bot::run::process_wake::enqueue(
        plane,
        computer,
        session,
        crate::bot::run::process_wake::WakeKind::Ended {
            exit_code,
            signal,
            stop_reason,
            snapshot,
            stage,
        },
    )
    .await;
    if let Some(bot) = outcome.queued_bot() {
        wake_bot(deps, bot);
    }
    if stop_reason == Some(USER_STOPPED_REASON) && matches!(outcome, WakeOutcome::Queued(_)) {
        plane
            .process_sessions()
            .note_user_stop_reported(computer, session);
    }
    outcome.settled()
}

/// Reconciles the Space's background sessions with a reconnect sync.
async fn on_sync(deps: &crate::bot::run::RunDeps, computer: Id, synced: Vec<SyncedProcessSession>) {
    let plane = &deps.plane;
    if plane.is_closed() {
        return;
    }
    let sessions = plane.process_sessions();
    // A running sync cancels any pending reconciling end before the session is
    // counted active again. The per-session gate serializes this with a
    // deferred finish that may already be checking its token.
    for sync in synced.iter().filter(|sync| sync.running) {
        let _gate = sessions.terminal_gate(computer, &sync.session).await;
        if plane.is_closed() {
            return;
        }
        sessions.invalidate_reconcile(computer, &sync.session);
    }
    if plane.is_closed() {
        return;
    }
    // Windows first: the Computer's cursors are the boundary the next read
    // continues from, and an unread tail the old process held is unrecoverable.
    let missing = sessions.sync_background(computer, &synced);
    for sync in &synced {
        let row = match plane
            .store
            .background_process(computer, sync.session.clone())
            .await
        {
            Ok(row) => row,
            Err(_) => continue,
        };
        let Some(row) = row else {
            // The Computer holds a session this Space has no metadata for.
            // It cannot be attributed to a Conversation, so it must not keep
            // running (and billing) as an orphan.
            stop_orphan(plane, computer, sync);
            continue;
        };
        if row.owner_key != sync.owner_key || row.bot_id.to_string() != sync.bot {
            stop_orphan(plane, computer, sync);
            continue;
        }
        if sync.running {
            // The window was reconciled by `sync_background`, which keeps a
            // live window's withheld tail across a transient reconnect, and
            // any pending reconciling end was cancelled above.
            continue;
        }
        if sync.has_pending_exit_event {
            // The Computer buffered this session's `ProcessEnded` and flushes
            // it right after this sync. Recording the exit here would claim
            // the deterministic wake command id with an empty snapshot, so
            // the real stop reason and final output could never be recorded.
            // The exit frame's own handler records the end.
            continue;
        }
        if row.status == BackgroundProcessStatus::Running {
            let _gate = sessions.terminal_gate(computer, &sync.session).await;
            if plane.is_closed() {
                return;
            }
            let current = plane
                .store
                .background_process(computer, sync.session.clone())
                .await
                .ok()
                .flatten();
            let Some(current) =
                current.filter(|current| current.status == BackgroundProcessStatus::Running)
            else {
                // Another exit path already recorded and woke this end.
                continue;
            };
            let _ = plane
                .store
                .mark_background_process_exited(
                    computer,
                    sync.session.clone(),
                    sync.exit_code,
                    now_millis(),
                )
                .await;
            sessions.background_ended(computer, &sync.session);
            let acting_user_id = current.acting_user_id;
            let user_stopped = sessions.peek_user_stopped(computer, &sync.session);
            let stop_reason = if user_stopped {
                USER_STOPPED_REASON
            } else {
                "the Computer reconnected after the process ended"
            };
            plane
                .links
                .notify_background_changed(computer, Some(acting_user_id));
            // A reconnect sync that records the end before the Computer's
            // exit notice arrived is a reconciled end: the mark stays for the
            // late confirmed exit notice to consume (and expires on its own if
            // none comes), and the late notice can append final output under
            // the ordinary wake id.
            wake_ended(
                deps,
                computer,
                &sync.session,
                sync.exit_code,
                None,
                Some(stop_reason),
                None,
                EndStage::Reconciled,
            )
            .await;
        }
    }
    // A session the Space counted as running but the Computer no longer
    // holds ended while no event could reach the old Space: record the end and
    // wake once, exactly as a lost `ProcessEnded` would have.
    for session in missing {
        ended_elsewhere(
            deps,
            computer,
            session,
            "the Computer no longer holds this process",
        )
        .await;
    }
}

/// Records that a session ended without its own exit event reaching this
/// Space, and wakes its Conversation once after a short grace.
///
/// The calibration sweep and a reconnect sync are the two places a lost
/// `ProcessEnded` is noticed. They can also notice a session whose exit notice
/// is merely in flight, so the end waits [`RECONCILE_EXIT_GRACE`] first: a real
/// notice that lands in time wakes with its final snapshot and stop reason,
/// and the deferred task then finds the row ended and does nothing. If the
/// notice arrives later still with final output, it appends one late-output
/// wake under the ordinary id; an empty or whitespace notice is recorded
/// without a second wake. The reconciled wake never claims output it does not
/// carry.
///
/// Each schedule takes a fresh reconcile token. A running reconnect sync
/// invalidates it before reactivating the session (and a finish re-checks the
/// token and active state under the terminal gate), so an obsolete deferred
/// end can never tombstone a process that is still running.
pub(crate) async fn ended_elsewhere(
    deps: &crate::bot::run::RunDeps,
    computer: Id,
    session: String,
    reason: &str,
) {
    let plane = &deps.plane;
    if plane.is_closed() {
        return;
    }
    let sessions = plane.process_sessions();
    let token = sessions.begin_reconcile(computer, &session);
    if sessions.is_active_background(computer, &session) {
        // A running sync counted the session again after the missing
        // observation; there is no end to reconcile.
        sessions.cancel_reconcile(computer, &session, token);
        return;
    }
    let row = plane
        .store
        .background_process(computer, session.clone())
        .await
        .ok()
        .flatten();
    if plane.is_closed() {
        sessions.cancel_reconcile(computer, &session, token);
        return;
    }
    let Some(row) = row else {
        sessions.forget_background(computer, &session);
        return;
    };
    if row.status == BackgroundProcessStatus::Exited {
        // The Computer's own exit notice already recorded and woke this end.
        sessions.cancel_reconcile(computer, &session, token);
        return;
    }
    let scope = EventScope::from_deps(deps);
    let reason = reason.to_owned();
    let grace = sessions.reconcile_exit_grace();
    tokio::spawn(async move {
        tokio::time::sleep(grace).await;
        let Some(deps) = scope.upgrade() else {
            return;
        };
        finish_reconciled_end(&deps, computer, session, &reason, token).await;
    });
}

/// Wakes one end that arrived before the start answer wrote its row.
///
/// The early `ProcessEnded` could not wake a Conversation because no row
/// named the process yet; the start answer wrote a row already ended, so this
/// records the wake it still owes. There is no later exit notice to merge.
pub(crate) async fn wake_unregistered_exit(
    deps: &crate::bot::run::RunDeps,
    computer: Id,
    session: String,
    reason: &str,
) {
    let plane = &deps.plane;
    let sessions = plane.process_sessions();
    let _gate = sessions.terminal_gate(computer, &session).await;
    if plane.is_closed() {
        return;
    }
    let row = plane
        .store
        .background_process(computer, session.clone())
        .await
        .ok()
        .flatten();
    let Some(row) = row else {
        sessions.forget_background(computer, &session);
        return;
    };
    if row.status == BackgroundProcessStatus::Running {
        let _ = plane
            .store
            .mark_background_process_exited(computer, session.clone(), None, now_millis())
            .await;
    }
    sessions.background_ended(computer, &session);
    let acting_user_id = row.acting_user_id;
    let user_stopped = sessions.peek_user_stopped(computer, &session);
    plane
        .links
        .notify_background_changed(computer, Some(acting_user_id));
    let reason = if user_stopped {
        USER_STOPPED_REASON
    } else {
        reason
    };
    let settled = wake_ended(
        deps,
        computer,
        &session,
        None,
        None,
        Some(reason),
        None,
        EndStage::Confirmed,
    )
    .await;
    if settled {
        sessions.take_user_stopped(computer, &session);
    }
}

/// Records the end the reconciling grace did not see replaced by the
/// Computer's own exit notice.
///
/// The terminal gate covers the token/active check, the durable transition,
/// and the wake append, so a race with a confirmed exit notice or a running
/// sync is serialized and the reconciled wake is appended before any late
/// output wake.
async fn finish_reconciled_end(
    deps: &crate::bot::run::RunDeps,
    computer: Id,
    session: String,
    reason: &str,
    token: u64,
) {
    let plane = &deps.plane;
    let sessions = plane.process_sessions();
    #[cfg(test)]
    let _finish_guard = sessions.reconcile_finish_guard();
    let _gate = sessions.terminal_gate(computer, &session).await;
    if plane.is_closed() {
        return;
    }
    if !sessions.reconcile_current(computer, &session, token) {
        // A later running sync or another schedule superseded this end.
        return;
    }
    if sessions.is_active_background(computer, &session) {
        // The Computer still runs the session, so this end is obsolete.
        sessions.cancel_reconcile(computer, &session, token);
        return;
    }
    let row = plane
        .store
        .background_process(computer, session.clone())
        .await
        .ok()
        .flatten();
    let Some(row) = row else {
        sessions.forget_background(computer, &session);
        return;
    };
    if row.status == BackgroundProcessStatus::Exited {
        // The Computer's exit notice landed during the grace and woke with
        // its final snapshot; nothing is left to reconcile.
        sessions.cancel_reconcile(computer, &session, token);
        return;
    }
    // The gate orders this read against a confirmed exit's transition; the
    // mark stays until that exit's wake append, so both wakes tell the same
    // user-stop story.
    let user_stopped = sessions.peek_user_stopped(computer, &session);
    let _ = plane
        .store
        .mark_background_process_exited(computer, session.clone(), None, now_millis())
        .await;
    sessions.background_ended(computer, &session);
    let acting_user_id = row.acting_user_id;
    plane
        .links
        .notify_background_changed(computer, Some(acting_user_id));
    // Leave the mark for a late confirmed exit to consume, so its supplemental
    // wake still reports the user stop; the mark expires if no notice comes.
    let reason = if user_stopped {
        USER_STOPPED_REASON
    } else {
        reason
    };
    wake_ended(
        deps,
        computer,
        &session,
        None,
        None,
        Some(reason),
        None,
        EndStage::Reconciled,
    )
    .await;
    // The reconciled transition and wake append are complete; release this
    // token only if it is still the latest schedule (a newer schedule began
    // during the append must keep its own token).
    sessions.cancel_reconcile(computer, &session, token);
}

/// Forgets a background session a successful stop already ended.
///
/// The stop's answer carried its final output, so the row and the sealed
/// launch rules have no further reader: keeping them would only leave a
/// tombstone a later restart could mistake for a resumable session.
pub(crate) async fn stop_background(
    plane: &EventPlane,
    computer: Id,
    session: &str,
    owner_key: Option<&str>,
) {
    let Some(owner_key) = owner_key else {
        return;
    };
    match plane
        .store
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(Some(row)) if row.owner_key == owner_key => {
            let _ = plane
                .store
                .delete_background_process(computer, row.session_id.clone())
                .await;
            delete_launch_secrets(&plane.secrets, computer, &row.session_id).await;
            plane
                .process_sessions()
                .forget_background(computer, &row.session_id);
            plane
                .links
                .notify_background_changed(computer, Some(row.acting_user_id));
        }
        Ok(Some(_)) | Ok(None) => {}
        Err(error) => log_failure("stop", error),
    }
}

/// Ends one synced session the Space cannot attribute to a recorded owner.
fn stop_orphan(plane: &EventPlane, computer: Id, sync: &SyncedProcessSession) {
    let Some(link) = plane.links.link(computer) else {
        return;
    };
    if link.channel_version() < PROCESS_BACKGROUND_VERSION {
        return;
    }
    link.notify_reliably(HostFrame::ProcessStopScope {
        bot: sync.bot.clone(),
        owner_key: Some(sync.owner_key.clone()),
        session: Some(sync.session.clone()),
    });
}

/// Rehydrates every running background process from the record at startup.
///
/// A row belongs to a process-local Hosted Computer only when this Space runs
/// Hosted sandboxes itself: those processes died with the previous Space
/// process, so their rows are tombstoned here instead of waiting for a
/// `ProcessSync` that can never come. A row on a channel Computer stays for the
/// reconnect's sync to reconcile.
pub(crate) async fn startup_reconcile(
    plane: &Arc<EventPlane>,
) -> Result<(), crate::store::StoreError> {
    let rows = plane.store.background_processes_all().await?;
    let local_hosted = plane.local_hosted.is_some() && plane.worker_runtime.is_none();
    let sessions = plane.process_sessions();
    for row in rows {
        if row.status == BackgroundProcessStatus::Exited {
            // An exited tombstone inside its retention window still answers
            // reads and wakes, so its launch rules must survive the restart
            // exactly like a running session's. The retention sweep deletes
            // the row and its sealed secret together.
            let launch =
                load_launch_secrets(&plane.secrets, row.computer_id, &row.session_id).await;
            sessions.hydrate_background(&row, launch);
            continue;
        }
        let stale_in_process = local_hosted
            && plane
                .state
                .read()
                .ok()
                .and_then(|state| {
                    state
                        .computers
                        .get(&row.computer_id)
                        .map(|view| view.kind.clone())
                })
                .is_some_and(|kind| kind == "hosted");
        if stale_in_process {
            // The old Space process owned the sandbox and its children; both
            // are gone, and no channel will ever report their exit.
            let _ = plane
                .store
                .mark_background_process_exited(
                    row.computer_id,
                    row.session_id.clone(),
                    None,
                    now_millis(),
                )
                .await;
            delete_launch_secrets(&plane.secrets, row.computer_id, &row.session_id).await;
            sessions.forget_background(row.computer_id, &row.session_id);
            continue;
        }
        let launch = load_launch_secrets(&plane.secrets, row.computer_id, &row.session_id).await;
        sessions.hydrate_background(&row, launch);
    }
    Ok(())
}

/// The cleanup handles a command cascade needs.
///
/// Command handlers hold no `CommandPlane`, and a plane-backed wake is not
/// wanted from a cascade: the process is ending, so its Conversation learns
/// about it from the recorded end only when the process asked for a notice.
pub(crate) struct Cleanup<'a> {
    store: &'a dyn crate::store::RecordBackend,
    secrets: &'a Secrets,
    links: &'a ComputerLinks,
    sessions: Arc<ProcessSessions>,
}

impl<'a> Cleanup<'a> {
    /// Builds the cleanup handles from the parts a command context owns.
    pub(crate) fn from_parts(
        store: &'a dyn crate::store::RecordBackend,
        secrets: &'a Secrets,
        links: &'a ComputerLinks,
        sessions: Arc<ProcessSessions>,
    ) -> Self {
        Self {
            store,
            secrets,
            links,
            sessions,
        }
    }

    /// Ends every background process one Bot started.
    pub(crate) async fn bot(&self, bot: Id) {
        match self.store.background_processes_for_bot(bot).await {
            Ok(rows) => self.cascade(rows).await,
            Err(error) => log_failure("bot", error),
        }
    }

    /// Ends one Bot's background processes on one Computer only.
    pub(crate) async fn bot_on_computer(&self, bot: Id, computer: Id) {
        match self.store.background_processes_for_bot(bot).await {
            Ok(rows) => {
                let rows = rows
                    .into_iter()
                    .filter(|row| row.computer_id == computer)
                    .collect();
                self.cascade(rows).await;
            }
            Err(error) => log_failure("bot", error),
        }
    }

    /// Ends every background process on one Computer.
    pub(crate) async fn computer(&self, computer: Id) {
        match self.store.background_processes_for_computer(computer).await {
            Ok(rows) => self.cascade(rows).await,
            Err(error) => log_failure("computer", error),
        }
    }

    /// Ends every background process of one Conversation.
    pub(crate) async fn chat(&self, chat: Id) {
        match self.store.background_processes_all().await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> =
                    rows.into_iter().filter(|row| row.chat_id == chat).collect();
                self.cascade(rows).await;
            }
            Err(error) => log_failure("chat", error),
        }
    }

    /// Ends the background processes one acting User started in one
    /// Conversation.
    ///
    /// A Group removal or role revocation withdraws exactly one User's
    /// authority in exactly one Conversation, so another User's process in
    /// the same Group keeps running.
    pub(crate) async fn chat_acting(&self, chat: Id, acting: Id) {
        match self.store.background_processes_all().await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> = rows
                    .into_iter()
                    .filter(|row| row.chat_id == chat && row.acting_user_id == acting)
                    .collect();
                self.cascade(rows).await;
            }
            Err(error) => log_failure("chat", error),
        }
    }

    /// Ends the background processes one Bot holds in one Conversation.
    ///
    /// Removing a Bot from a Group withdraws the Bot from that Conversation
    /// for every User, so each of its processes there ends.
    pub(crate) async fn chat_bot(&self, chat: Id, bot: Id) {
        match self.store.background_processes_all().await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> = rows
                    .into_iter()
                    .filter(|row| row.chat_id == chat && row.bot_id == bot)
                    .collect();
                self.cascade(rows).await;
            }
            Err(error) => log_failure("chat", error),
        }
    }

    /// Ends the Conversation's background processes whose acting User a
    /// retained-role set does not name.
    ///
    /// Revoking an Everyone Grant lowers every User who held only that Grant,
    /// so the processes they started in the Conversation end while the
    /// Owner's and explicitly retained Users' processes stay.
    pub(crate) async fn chat_except(&self, chat: Id, keep: &HashSet<Id>) {
        match self.store.background_processes_all().await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> = rows
                    .into_iter()
                    .filter(|row| row.chat_id == chat && !keep.contains(&row.acting_user_id))
                    .collect();
                self.cascade(rows).await;
            }
            Err(error) => log_failure("chat", error),
        }
    }

    /// Ends every background process one User's access authorized.
    ///
    /// A departing Member's processes can live on Bots and Computers that
    /// survive them; the acting User is the one field every such row shares.
    pub(crate) async fn acting_user(&self, acting: Id) {
        match self.store.background_processes_all().await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> = rows
                    .into_iter()
                    .filter(|row| row.acting_user_id == acting)
                    .collect();
                self.cascade(rows).await;
            }
            Err(error) => log_failure("user", error),
        }
    }

    /// Ends the listed background processes, then deletes their rows and
    /// sealed launch rules.
    ///
    /// One `ProcessStopScope` per `(Computer, Bot, owner)` reaches the Computer
    /// before any row disappears: a daemon that speaks channel version 18 ends
    /// the sessions, and an older one silently drops the frame (the writer gate
    /// never lets it reach the wire). The owner is part of the scope on
    /// purpose: a cascade for one Conversation, one departing Member, or one
    /// expired process must never stop another User's process on the same Bot
    /// and Computer. The deletion is what keeps a later hydration from
    /// resurrecting a process the Space no longer owns.
    pub(crate) async fn cascade(&self, rows: Vec<BackgroundProcessRow>) {
        if rows.is_empty() {
            return;
        }
        let mut scopes: BTreeMap<(Id, Id, String), ()> = BTreeMap::new();
        for row in &rows {
            scopes.insert((row.computer_id, row.bot_id, row.owner_key.clone()), ());
        }
        for ((computer, bot, owner_key), ()) in scopes {
            self.stop_scope(computer, bot, Some(&owner_key), None);
        }
        for row in rows {
            if let Err(error) = self
                .store
                .delete_background_process(row.computer_id, row.session_id.clone())
                .await
            {
                log_failure("row", error);
            }
            delete_launch_secrets(self.secrets, row.computer_id, &row.session_id).await;
            self.sessions
                .forget_background(row.computer_id, &row.session_id);
            self.links
                .notify_background_changed(row.computer_id, Some(row.acting_user_id));
        }
    }

    /// Tells one Computer to end one owner's background sessions, or one
    /// session when `session` names it.
    ///
    /// `owner_key: None` is the deliberate bot-wide scope of a Bot deletion or
    /// move; every scoped cleanup passes the owner key of the rows it removes.
    fn stop_scope(&self, computer: Id, bot: Id, owner_key: Option<&str>, session: Option<&str>) {
        if let Some(manager) = self.sessions.manager_if_any(computer) {
            manager.stop_scope(&bot.to_string(), owner_key, session);
            return;
        }
        let Some(link) = self.links.link(computer) else {
            return;
        };
        if link.channel_version() < PROCESS_BACKGROUND_VERSION {
            return;
        }
        link.notify_reliably(HostFrame::ProcessStopScope {
            bot: bot.to_string(),
            owner_key: owner_key.map(ToOwned::to_owned),
            session: session.map(ToOwned::to_owned),
        });
    }
}

/// Logs one cleanup failure without failing the command that already
/// committed.
fn log_failure(scope: &'static str, error: crate::store::StoreError) {
    tracing::warn!(
        target: "neha::process",
        event = "process.cascade_failed",
        scope,
        error = %error,
        "a background process cascade step failed"
    );
}

/// Ends every running background process of one Computer after its Worker is
/// gone, and reaps exited tombstones past their retention.
///
/// A Worker drain or a Hosted Compute refusal stops the machine the processes
/// run on, so their rows cannot be resumed by any reconnect. Each process that
/// asked for a notice gets exactly one terminal wake; the row then leaves
/// before a retry could wake an already stopped Worker again.
pub(crate) async fn reap_computer(deps: &crate::bot::run::RunDeps, computer: Id, reason: &str) {
    let plane = &deps.plane;
    let rows = match plane
        .store
        .background_processes_for_computer(computer)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            log_failure("computer", error);
            return;
        }
    };
    stop_and_forget(Some(deps), &deps.plane, rows, Some(reason)).await;
}

/// Sweeps expired Hosted lifetimes and retention-expired tombstones.
///
/// The Computer enforces the same two limits locally even while disconnected;
/// this Space-side sweep is the belt to that brace. A row whose Space-side
/// deadline passed is stopped and forgotten, and a wake is sent once when the
/// process asked for one. An exited tombstone is removed after the same
/// retention the Computer gives its own record.
pub(crate) async fn sweep(plane: Arc<EventPlane>) {
    // A Space that never installed Run dependencies (a unit test) still reaps
    // expired rows; it just cannot append the terminal wake.
    let deps = plane
        .process_sessions()
        .event_scope()
        .and_then(|scope| scope.upgrade());
    let rows = match plane.store.background_processes_all().await {
        Ok(rows) => rows,
        Err(error) => {
            log_failure("sweep", error);
            return;
        }
    };
    let now = now_millis();
    let retention = i64::try_from(neha_computer::local::EXITED_BACKGROUND_RETENTION.as_millis())
        .unwrap_or(i64::MAX);
    let mut expired = Vec::new();
    let mut reaped = Vec::new();
    for row in rows {
        match row.status {
            BackgroundProcessStatus::Running => {
                if row.expires_at.is_some_and(|deadline| deadline <= now) {
                    expired.push(row);
                }
            }
            BackgroundProcessStatus::Exited => {
                if row
                    .exited_at
                    .or(Some(row.updated_at))
                    .is_some_and(|exited| exited.saturating_add(retention) <= now)
                {
                    reaped.push(row);
                }
            }
        }
    }
    if !expired.is_empty() {
        stop_and_forget(
            deps.as_ref(),
            &plane,
            expired,
            Some("the Hosted Computer's background-process lifetime limit was reached"),
        )
        .await;
    }
    if !reaped.is_empty() {
        stop_and_forget(deps.as_ref(), &plane, reaped, None).await;
    }
}

/// Stops, optionally wakes, and forgets the listed running processes.
///
/// `reason` is the terminal stop reason a wake reports, or `None` for a
/// retention reap that needs no wake. Exited rows that were already reported
/// are deleted without another wake.
async fn stop_and_forget(
    deps: Option<&crate::bot::run::RunDeps>,
    plane: &EventPlane,
    rows: Vec<BackgroundProcessRow>,
    reason: Option<&str>,
) {
    if rows.is_empty() {
        return;
    }
    let cleanup = Cleanup {
        store: plane.store.as_ref(),
        secrets: &plane.secrets,
        links: &plane.links,
        sessions: plane.process_sessions(),
    };
    // Stop the computers first; the rows are still readable for the wake text.
    // Every scope names its own session: this list is a selected subset (one
    // expired lifetime, or one drained Computer), so a bot-wide stop would end
    // sessions this sweep never selected.
    // Every row is named by its own session: a running one is stopped, and an
    // exited tombstone past its retention is reclaimed so the Computer does not
    // keep its output buffer until an unrelated start happens to arrive.
    for row in rows.iter() {
        cleanup.stop_scope(
            row.computer_id,
            row.bot_id,
            Some(&row.owner_key),
            Some(&row.session_id),
        );
    }
    for row in &rows {
        let running = row.status == BackgroundProcessStatus::Running;
        if running {
            let _ = plane
                .store
                .mark_background_process_exited(
                    row.computer_id,
                    row.session_id.clone(),
                    None,
                    now_millis(),
                )
                .await;
            plane
                .links
                .notify_background_changed(row.computer_id, Some(row.acting_user_id));
        }
        if running
            && row.notify_on_exit
            && let (Some(deps), Some(reason)) = (deps, reason)
        {
            let _ = wake_ended(
                deps,
                row.computer_id,
                &row.session_id,
                None,
                None,
                Some(reason),
                None,
                EndStage::Confirmed,
            )
            .await;
        }
        if let Err(error) = plane
            .store
            .delete_background_process(row.computer_id, row.session_id.clone())
            .await
        {
            log_failure("row", error);
        }
        delete_launch_secrets(&plane.secrets, row.computer_id, &row.session_id).await;
        plane
            .process_sessions()
            .forget_background(row.computer_id, &row.session_id);
        plane
            .links
            .notify_background_changed(row.computer_id, Some(row.acting_user_id));
    }
}

/// Corrects the stored watch state after one read or write armed or spent it.
///
/// The Computer echoes the generation it armed on the start/read/write answer;
/// the Space stores it so a late fired frame can only clear its own watch.
pub(crate) async fn record_watch_request(
    plane: &EventPlane,
    computer: Id,
    session: &str,
    watch_id: Option<u64>,
    watch: Option<u32>,
    max_secs: Option<u32>,
) {
    let idle = watch.filter(|secs| *secs > 0);
    let max = idle.map(|_| max_secs.unwrap_or(neha_computer::local::DEFAULT_WATCH_MAX_SECS));
    let watch_id = idle.and(watch_id);
    if let Err(error) = plane
        .store
        .update_background_process_watch(computer, session.to_owned(), watch_id, idle, max)
        .await
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.watch_record_failed",
            computer = %computer,
            error = %error,
            "a background watch request could not be recorded"
        );
    }
    if let Ok(Some(row)) = plane
        .store
        .background_process(computer, session.to_owned())
        .await
    {
        plane
            .links
            .notify_background_changed(computer, Some(row.acting_user_id));
    }
}

/// Resets the automatic-wake budget of one ownership domain.
///
/// A new User Message is the human's answer to a process loop: from then on
/// the Bot may arm silence watches again. Only the domain's own rows are
/// touched, so a chatty process in another Conversation keeps its spent
/// budget. The counter is reset with one targeted UPDATE: a concurrent exit or
/// cascade must not be overwritten by a stale full-row snapshot, and an UPDATE
/// against a row that is already gone changes nothing instead of recreating a
/// live process from a tombstone.
pub(crate) async fn clear_auto_wakes(
    store: &dyn crate::store::RecordBackend,
    chat: Id,
    thread: Option<Id>,
    acting: Id,
) {
    let owner = owner_key(chat, thread, acting);
    if let Err(error) = store.reset_background_process_auto_wakes(owner).await {
        log_failure("wake-budget", error);
    }
}

/// Returns the durable metadata one owner's background sessions carry.
pub(crate) async fn owner_rows(
    store: &dyn crate::store::RecordBackend,
    bot: Id,
    owner_key: &str,
) -> Vec<BackgroundProcessRow> {
    store
        .background_processes_for_owner(bot, owner_key.to_owned())
        .await
        .unwrap_or_default()
}

/// Merges one Computer listing with the Space's durable background metadata.
///
/// The Computer names what it really runs and its own cursors; the row names
/// the label, working directory, start time, watch state, and recorded exit.
/// `sessions` is the Space's own listing, already filtered to the current Run
/// and the acting owner's background sessions.
pub(crate) fn listing_entry(
    info: &ProcessInfo,
    row: Option<&BackgroundProcessRow>,
    model_cursors: Option<(u64, u64)>,
    last_output_age_secs: Option<u64>,
) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "session_id": info.session,
        "command": info.command,
        "label": info.label,
        "background": info.background,
        "owner_key": info.owner_key,
        "pty": info.pty,
        "watch_armed": info.watch_armed,
        "notify_on_exit": info.notify_on_exit,
        "running": !info.exited,
        "exit_code": null,
        "started_at": null,
        "last_output_age_secs": last_output_age_secs,
        "stdout_cursor": model_cursors.map_or(info.stdout_cursor, |cursors| cursors.0),
        "stderr_cursor": model_cursors.map_or(info.stderr_cursor, |cursors| cursors.1),
        "cwd": null,
    });
    if let Some(row) = row {
        entry["label"] = serde_json::json!(if row.label.is_empty() {
            None::<String>
        } else {
            Some(row.label.clone())
        });
        entry["cwd"] = serde_json::json!(row.cwd);
        entry["pty"] = serde_json::json!(row.pty);
        entry["notify_on_exit"] = serde_json::json!(row.notify_on_exit);
        // A start-armed watch names no generation until it fires, so the
        // requested idle window is the durable evidence that one is armed.
        entry["watch_armed"] =
            serde_json::json!(row.watch_id.is_some() || row.watch_idle_secs.is_some());
        entry["running"] = serde_json::json!(row.status == BackgroundProcessStatus::Running);
        entry["exit_code"] = serde_json::json!(row.exit_code);
        entry["started_at"] = serde_json::json!(row.created_at);
    }
    entry
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind, RunOrigin};

    use neha_computer::HostFrame;
    use serde_json::json;

    use super::{
        BackgroundProcessRow, BackgroundProcessStatus, Cleanup, clean_text, clear_auto_wakes,
        delete_launch_secrets, flush_early_watch_if_recorded, load_launch_secrets, now_millis,
        owner_key, reap_computer, record_watch_request, startup_reconcile, store_launch_secrets,
        sweep,
    };
    use crate::bot::process_sessions::LaunchSecrets;
    use crate::bot::run::process_wake::{
        ENDED_WAKE_TAG, EndStage, MAX_PROCESS_AUTO_WAKES, WakeOutcome, wake_command,
    };
    use crate::commands::fixtures::TestSpace;

    /// Opens one disposable Space and returns its plane.
    async fn space() -> (
        tempfile::TempDir,
        crate::Running,
        Arc<crate::bot::process_sessions::EventPlane>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let running = crate::server::start(home, 0).await.unwrap();
        let plane = Arc::clone(&running.server.plane);
        (dir, running, plane)
    }

    fn row(
        computer: Id,
        bot: Id,
        chat: Id,
        acting: Id,
        owner: &str,
        session: &str,
        status: BackgroundProcessStatus,
    ) -> BackgroundProcessRow {
        BackgroundProcessRow {
            computer_id: computer,
            session_id: session.to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            acting_user_id: acting,
            owner_key: owner.to_owned(),
            label: String::new(),
            command_summary: "sleep 5".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: false,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status,
            exit_code: None,
            created_at: now_millis(),
            updated_at: now_millis(),
            exited_at: (status == BackgroundProcessStatus::Exited).then(now_millis),
            expires_at: None,
        }
    }

    /// Builds the cleanup handles for one test Space.
    fn cleanup<'a>(plane: &'a Arc<crate::bot::process_sessions::EventPlane>) -> Cleanup<'a> {
        Cleanup {
            store: plane.store.as_ref(),
            secrets: &plane.secrets,
            links: &plane.links,
            sessions: plane.process_sessions(),
        }
    }

    /// One Space with a Chat, Bot, and anchor Message whose background
    /// process asks for an exit wake.
    struct WakeFixture {
        space: TestSpace,
        bot: Id,
        computer: Id,
        owner_key: String,
    }

    impl WakeFixture {
        async fn open(notify_on_exit: bool) -> Self {
            let space = TestSpace::open().await;
            // The wake appends a Run; this fixture reads it from Hot state and
            // must not let a pump start the Run against no model.
            space.plane.runs.stop();
            let owner = Id::new();
            let bot = Id::new();
            let computer = Id::new();
            let chat = Id::new();
            let message = Id::new();
            space
                .record(
                    Id::new(),
                    "process-wake",
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            json!({"display_name": "Ada", "is_admin": false}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "local",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({"message": message, "chat": chat, "text": "run it"}),
                        ),
                    ],
                    json!({}),
                )
                .await;
            let owner_key = owner_key(chat, None, owner);
            let mut process = row(
                computer,
                bot,
                chat,
                owner,
                &owner_key,
                "bg-1",
                BackgroundProcessStatus::Running,
            );
            process.origin_message_id = message;
            process.notify_on_exit = notify_on_exit;
            space
                .plane
                .store
                .insert_background_process(process)
                .await
                .unwrap();
            Self {
                space,
                bot,
                computer,
                owner_key,
            }
        }

        /// Returns the wake text of the queued ProcessEvent Run for one
        /// session.
        fn wake_input(&self, session: &str) -> Option<String> {
            self.wake_inputs(session).into_iter().next()
        }

        /// Returns every queued ProcessEvent Run input for one session, in
        /// state order. A reconciled end and a later confirmed exit can both
        /// hold one.
        fn wake_inputs(&self, session: &str) -> Vec<String> {
            let marker = format!("[background process {session}]");
            let state = self.space.state.read().unwrap();
            let mut inputs: Vec<(neha::seq::Seq, String)> = state
                .runs
                .values()
                .filter_map(|run| {
                    if run.origin != RunOrigin::ProcessEvent {
                        return None;
                    }
                    let input = run.input.as_deref()?;
                    (input.lines().next() == Some(marker.as_str()))
                        .then(|| (run.seq, input.to_owned()))
                })
                .collect();
            inputs.sort_by_key(|(seq, _)| *seq);
            inputs.into_iter().map(|(_, input)| input).collect()
        }
    }

    /// One Computer as the live State holds it, for startup reconciliation.
    fn computer_view(id: Id, kind: &str) -> crate::state::ComputerView {
        crate::state::ComputerView {
            default_working_dir: None,
            id,
            paired: None,
            owner: Id::new(),
            kind: kind.to_owned(),
            online: true,
            workspace: "/deployment/specific".to_owned(),
            name: kind.to_owned(),
            sharing: neha::record::ComputerSharing::Exclusive,
            space: false,
            screen_geometry: None,
            screen: true,
            supports_local_viewing: true,
            supports_local_control: true,
            screen_viewers: Some(0),
            app_control: true,
            permissions: Vec::new(),
            asleep: false,
            starting: false,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            path_style: neha::folder::PathStyle::Posix,
            sandboxed: Some(true),
            granted_bots: Vec::new(),
            home_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
        }
    }

    /// A process-local Hosted Computer's rows died with the old Space process:
    /// startup tombstones them and removes their secrets. A channel Computer's
    /// rows stay for its reconnect's `ProcessSync`.
    #[tokio::test(flavor = "multi_thread")]
    async fn startup_tombstones_in_process_hosted_rows_and_keeps_channel_rows() {
        let (_dir, running, plane) = space().await;
        assert!(
            plane.local_hosted.is_some() && plane.worker_runtime.is_none(),
            "the test Space runs its Hosted sandboxes in process"
        );
        let hosted = Id::new();
        let local = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        {
            let mut state = plane.state.write().unwrap();
            state
                .computers
                .insert(hosted, computer_view(hosted, "hosted"));
            state.computers.insert(local, computer_view(local, "local"));
        }
        for (computer, session) in [(hosted, "h-1"), (local, "l-1")] {
            plane
                .store
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
            store_launch_secrets(&plane.secrets, computer, session, &LaunchSecrets::default())
                .await
                .unwrap();
        }
        // An exited tombstone inside its retention window still answers reads
        // and wakes, so its launch rules must survive the restart too.
        plane
            .store
            .insert_background_process(row(
                local,
                bot,
                chat,
                acting,
                &owner,
                "l-exited",
                BackgroundProcessStatus::Exited,
            ))
            .await
            .unwrap();
        let exited_launch = LaunchSecrets {
            token: Some("bot-token-value".to_owned()),
            values: vec!["vault-value".to_owned()],
        };
        store_launch_secrets(&plane.secrets, local, "l-exited", &exited_launch)
            .await
            .unwrap();

        startup_reconcile(&plane).await.unwrap();

        let hosted_row = plane
            .store
            .background_process(hosted, "h-1".to_owned())
            .await
            .unwrap()
            .expect("the tombstone stays readable");
        assert_eq!(
            hosted_row.status,
            BackgroundProcessStatus::Exited,
            "an in-process Hosted process did not survive the Space restart"
        );
        assert!(
            load_launch_secrets(&plane.secrets, hosted, "h-1")
                .await
                .is_none(),
            "its launch rules die with it"
        );
        assert!(
            plane
                .process_sessions()
                .launch_secrets(hosted, "h-1")
                .is_none(),
            "no window resumes"
        );
        let local_row = plane
            .store
            .background_process(local, "l-1".to_owned())
            .await
            .unwrap()
            .expect("a channel Computer's row waits for its reconnect");
        assert_eq!(local_row.status, BackgroundProcessStatus::Running);
        assert!(
            plane
                .process_sessions()
                .launch_secrets(local, "l-1")
                .is_some(),
            "the sealed launch rules are rehydrated for the reconnect"
        );
        let hydrated = plane
            .process_sessions()
            .launch_secrets(local, "l-exited")
            .expect("an exited row keeps its launch rules for a later read");
        assert_eq!(hydrated.token.as_deref(), Some("bot-token-value"));
        assert_eq!(hydrated.values, vec!["vault-value".to_owned()]);
        running.shutdown().await;
    }

    /// A reconnect sync that names a buffered exit must leave the end to the
    /// `ProcessEnded` frame that follows it: recording an empty-snapshot end
    /// here would claim the deterministic wake command id first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_with_a_pending_exit_leaves_the_end_to_the_exit_frame() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        for session in ["pending", "gone"] {
            plane
                .store
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
        }
        let deps = running.server.run_deps();
        super::on_sync(
            &deps,
            computer,
            vec![
                neha_computer::SyncedProcessSession {
                    bot: bot.to_string(),
                    owner_key: owner.clone(),
                    session: "pending".to_owned(),
                    pty: false,
                    running: false,
                    exit_code: None,
                    has_pending_exit_event: true,
                    stdout_cursor: 5,
                    stderr_cursor: 0,
                },
                neha_computer::SyncedProcessSession {
                    bot: bot.to_string(),
                    owner_key: owner,
                    session: "gone".to_owned(),
                    pty: false,
                    running: false,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 3,
                    stderr_cursor: 0,
                },
            ],
        )
        .await;
        let pending = plane
            .store
            .background_process(computer, "pending".to_owned())
            .await
            .unwrap()
            .expect("the row stays until its exit frame");
        assert_eq!(
            pending.status,
            BackgroundProcessStatus::Running,
            "a buffered exit is applied by the frame that carries its snapshot"
        );
        let gone = plane
            .store
            .background_process(computer, "gone".to_owned())
            .await
            .unwrap()
            .expect("a vanished row is tombstoned");
        assert_eq!(
            gone.status,
            BackgroundProcessStatus::Exited,
            "a session with no buffered exit is recorded ended at the sync"
        );
        // Both windows were reconciled from the Computer's cursors, including
        // the signal-ended session the old sync filter skipped.
        assert_eq!(
            plane.process_sessions().model_cursors(computer, "pending"),
            (5, 0)
        );
        assert_eq!(
            plane.process_sessions().model_cursors(computer, "gone"),
            (3, 0)
        );
        running.shutdown().await;
    }

    /// A person's stop reaches the exit wake as a user stop: the kill signal
    /// is not reported as the cause, the session is closed to process_read,
    /// and the mark is consumed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_user_stop_reaches_the_exit_wake_as_a_user_stop() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("last words\n".to_owned()),
            },
        )
        .await;
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(
            input.contains("Do not restart it unless the User asks"),
            "{input}"
        );
        assert!(
            input.contains("cannot be read with process_read"),
            "{input}"
        );
        assert!(input.contains("last words"), "{input}");
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(
            !input.contains("read the rest with process_read"),
            "{input}"
        );
        assert!(
            !input.contains("Use process_list and process_read"),
            "{input}"
        );
        assert!(
            !plane
                .process_sessions()
                .take_user_stopped(fixture.computer, "bg-1"),
            "the exit consumes the stop mark"
        );
    }

    /// A process that asked for no exit wake still consumes the stop mark, so
    /// a later natural exit cannot be reported as a user stop.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_user_stop_mark_is_consumed_without_an_exit_wake() {
        let fixture = WakeFixture::open(false).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        assert!(
            fixture.wake_input("bg-1").is_none(),
            "notify_on_exit=false queues no wake"
        );
        assert!(
            !plane
                .process_sessions()
                .take_user_stopped(fixture.computer, "bg-1"),
            "the mark is consumed before the notify_on_exit check"
        );
        let ended = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays as a tombstone");
        assert_eq!(ended.status, BackgroundProcessStatus::Exited);
    }

    /// A stop reason the Computer already reported wins over the user-stop
    /// mark; only the mark is still consumed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_user_stop_keeps_an_existing_computer_stop_reason() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: None,
                stop_reason: Some("the Computer stopped it".to_owned()),
                snapshot: None,
            },
        )
        .await;
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("ended by the Computer (the Computer stopped it)"),
            "{input}"
        );
        assert!(!input.contains("stopped directly by a user"), "{input}");
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(
            !plane
                .process_sessions()
                .take_user_stopped(fixture.computer, "bg-1"),
            "the mark is consumed even when the Computer's reason wins"
        );
    }

    /// A sync that leaves the end to a buffered exit frame keeps the stop mark
    /// for the frame that actually records the end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_with_a_pending_exit_keeps_the_user_stop_mark() {
        let space = TestSpace::open().await;
        space.plane.runs.stop();
        let plane = Arc::clone(&space.plane);
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        for session in ["running", "pending", "gone"] {
            plane
                .store
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
            plane
                .process_sessions()
                .mark_user_stopped(computer, session);
        }
        let synced =
            |session: &str, running: bool, pending: bool| neha_computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: owner.clone(),
                session: session.to_owned(),
                pty: false,
                running,
                exit_code: None,
                has_pending_exit_event: pending,
                stdout_cursor: 0,
                stderr_cursor: 0,
            };
        super::on_sync(
            space.deps(),
            computer,
            vec![
                synced("running", true, false),
                synced("pending", false, true),
                synced("gone", false, false),
            ],
        )
        .await;
        let sessions = plane.process_sessions();
        assert!(
            sessions.take_user_stopped(computer, "running"),
            "a running sync must leave the mark for the real exit"
        );
        assert!(
            sessions.take_user_stopped(computer, "pending"),
            "a buffered exit must leave the mark to the ProcessEnded frame"
        );
        assert!(
            sessions.peek_user_stopped(computer, "gone"),
            "the reconciled branch that records the end leaves the mark for the late exit notice"
        );
    }

    /// Waits for one session to hold at least `count` queued ProcessEvent
    /// wake inputs. The reconciled path sleeps its (test-shortened) grace
    /// before waking; yielding avoids a wall-clock poll interval.
    async fn wait_for_wake_inputs(
        fixture: &WakeFixture,
        session: &str,
        count: usize,
    ) -> Vec<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let inputs = fixture.wake_inputs(session);
            if inputs.len() >= count {
                return inputs;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "waiting for {count} wake(s) of {session}, saw {}",
                inputs.len()
            );
            tokio::task::yield_now().await;
        }
    }

    /// The calibration and reconnect paths can record the end before an exit
    /// frame arrives. The reconciled wake reports the user stop without
    /// promising output it does not carry, and leaves the mark for a late
    /// confirmed exit.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconciled_wake_reports_a_user_stop_without_promising_missing_output() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_millis(1));
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::ended_elsewhere(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
        )
        .await;
        let input = wait_for_wake_inputs(&fixture, "bg-1", 1).await.remove(0);
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(
            input.contains("Do not restart it unless the User asks"),
            "{input}"
        );
        assert!(
            input.contains("cannot be read with process_read"),
            "{input}"
        );
        assert!(!input.contains("final output is below"), "{input}");
        assert!(!input.contains("Last output"), "{input}");
        assert!(
            !input.contains("the Computer no longer holds this process"),
            "{input}"
        );
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(
            !input.contains("read the rest with process_read"),
            "{input}"
        );
        assert!(
            !input.contains("Use process_list and process_read"),
            "{input}"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a late confirmed exit still needs the stop mark"
        );
    }

    /// A real exit notice landing during the reconciling grace wins: one wake
    /// carries the final snapshot and the user-stop reason, and the deferred
    /// reconcile finds the row ended and does nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconciled_end_yields_to_the_computers_exit_notice() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        // Hold the deferred reconciler back so the Computer's notice arrives
        // first without racing a wall clock.
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_secs(60));
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        // The missing sync has already stopped counting this session as
        // active work; only then does the reconcile path schedule its end.
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::ended_elsewhere(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
        )
        .await;
        let waiting = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays until the grace expires");
        assert_eq!(
            waiting.status,
            BackgroundProcessStatus::Running,
            "the deferred reconcile has not run inside the grace"
        );
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("last words\n".to_owned()),
            },
        )
        .await;
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(input.contains("Its final output is below;"), "{input}");
        assert!(input.contains("last words"), "{input}");
        assert!(!input.contains("SIGKILL"), "{input}");
        // The deferred task runs this after its grace; the row is already
        // ended, so it records nothing and appends no wake.
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            1,
            "the deferred reconcile adds no wake after the real exit"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the stop mark"
        );
    }

    /// A real exit notice that arrives after the reconciling wake still
    /// appends its final snapshot under the ordinary wake id and keeps the
    /// user-stop reason from the mark the reconciled wake left behind, even
    /// after all eight automatic wakes were already spent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_exit_appends_final_output_after_a_reconciled_end() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_millis(1));
        for _ in 0..MAX_PROCESS_AUTO_WAKES {
            plane
                .store
                .bump_background_process_auto_wakes(fixture.computer, "bg-1".to_owned())
                .await
                .unwrap();
        }
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::ended_elsewhere(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
        )
        .await;
        let first = wait_for_wake_inputs(&fixture, "bg-1", 1).await.remove(0);
        assert!(
            first.contains("End: stopped directly by a user."),
            "{first}"
        );
        assert!(!first.contains("final output is below"), "{first}");
        assert!(!first.contains("late words"), "{first}");

        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("late words\n".to_owned()),
            },
        )
        .await;
        let inputs = wait_for_wake_inputs(&fixture, "bg-1", 2).await;
        let late = inputs
            .iter()
            .find(|input| input.contains("late words"))
            .expect("the late exit appends its final snapshot");
        assert!(late.contains("End: stopped directly by a user."), "{late}");
        assert!(late.contains("Its final output is below;"), "{late}");
        assert!(!late.contains("SIGKILL"), "{late}");
        assert!(
            late.contains("arrived late, after its end was already recorded"),
            "{late}"
        );
        assert!(
            !late.contains("A background process you started has ended."),
            "the late notice does not repeat the end notice: {late}"
        );
        assert!(
            !late.contains("Its output is kept"),
            "a closed session never promises its output stays readable: {late}"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the stop mark"
        );
    }

    /// Runs the confirmed-exit/reconciler race with the reconciler polled
    /// first (`on_ended_first == false`) or `on_ended` polled first.
    async fn confirmed_reconciler_race(on_ended_first: bool) {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        let ended = neha_computer::SessionEnded {
            bot: fixture.bot.to_string(),
            run: Id::new().to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(fixture.owner_key.clone()),
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("late words\n".to_owned()),
        };
        if on_ended_first {
            let (_, _) = tokio::join!(
                super::on_ended(fixture.space.deps(), fixture.computer, ended),
                super::finish_reconciled_end(
                    fixture.space.deps(),
                    fixture.computer,
                    "bg-1".to_owned(),
                    "the Computer no longer holds this process",
                    token,
                ),
            );
        } else {
            let (_, _) = tokio::join!(
                super::finish_reconciled_end(
                    fixture.space.deps(),
                    fixture.computer,
                    "bg-1".to_owned(),
                    "the Computer no longer holds this process",
                    token,
                ),
                super::on_ended(fixture.space.deps(), fixture.computer, ended),
            );
        }
        let inputs = fixture.wake_inputs("bg-1");
        assert!(
            (1..=2).contains(&inputs.len()),
            "one transition path or both may wake: {inputs:?}"
        );
        for input in &inputs {
            assert!(
                input.contains("End: stopped directly by a user."),
                "every wake keeps the user-stop cause: {input}"
            );
            assert!(
                !input.contains("the Computer no longer holds this process"),
                "no wake falls back to the generic reason: {input}"
            );
            assert!(
                !input.contains("SIGKILL"),
                "the kill signal is never reported: {input}"
            );
        }
        let with_output: Vec<&String> = inputs
            .iter()
            .filter(|input| input.contains("late words"))
            .collect();
        assert_eq!(with_output.len(), 1, "the snapshot lands in one wake");
        assert!(
            with_output[0].contains("Its final output is below;"),
            "{:?}",
            with_output[0]
        );
        if !on_ended_first {
            assert_eq!(
                inputs.len(),
                2,
                "the reconciler and late notice both wake: {inputs:?}"
            );
            assert!(
                !inputs[0].contains("late words"),
                "the reconciled wake is appended before the late output: {inputs:?}"
            );
            assert!(
                inputs[1].contains("late words"),
                "the late output follows the reconciled wake: {inputs:?}"
            );
        }
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the stop mark"
        );
    }

    /// The Computer's confirmed exit and the reconciler can both start their
    /// terminal transition at once. Whichever is polled first, the snapshot is
    /// never dropped and both wakes tell the same user-stop story.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_confirmed_exit_and_a_reconciler_share_one_user_stop_cause() {
        confirmed_reconciler_race(false).await;
        confirmed_reconciler_race(true).await;
    }

    /// A confirmed exit that claims the gate before the reconciler records
    /// the row first; the reconciler then finds the row ended and adds no wake.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exit_notice_that_claims_the_gate_first_leaves_the_reconciler_nothing() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(7),
                signal: None,
                stop_reason: None,
                snapshot: Some("final words\n".to_owned()),
            },
        )
        .await;
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            1,
            "the confirmed exit already recorded the end: {inputs:?}"
        );
        assert!(
            inputs[0].contains("A background process you started has ended."),
            "{}",
            inputs[0]
        );
        assert!(
            inputs[0].contains("End: stopped directly by a user."),
            "{}",
            inputs[0]
        );
        assert!(inputs[0].contains("final words"), "{}", inputs[0]);
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(7), "the confirmed exit code is durable");
    }

    /// Runs the reconnect-sync/exit-notice race with the sync polled first
    /// (`on_ended_first == false`) or `on_ended` polled first.
    async fn reconnect_sync_ended_race(on_ended_first: bool) {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let synced = vec![neha_computer::SyncedProcessSession {
            bot: fixture.bot.to_string(),
            owner_key: fixture.owner_key.clone(),
            session: "bg-1".to_owned(),
            pty: false,
            running: false,
            exit_code: None,
            has_pending_exit_event: false,
            stdout_cursor: 0,
            stderr_cursor: 0,
        }];
        let ended = neha_computer::SessionEnded {
            bot: fixture.bot.to_string(),
            run: Id::new().to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(fixture.owner_key.clone()),
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("late words\n".to_owned()),
        };
        if on_ended_first {
            let (_, _) = tokio::join!(
                super::on_ended(fixture.space.deps(), fixture.computer, ended),
                super::on_sync(fixture.space.deps(), fixture.computer, synced),
            );
        } else {
            let (_, _) = tokio::join!(
                super::on_sync(fixture.space.deps(), fixture.computer, synced),
                super::on_ended(fixture.space.deps(), fixture.computer, ended),
            );
        }
        let inputs = fixture.wake_inputs("bg-1");
        assert!(
            (1..=2).contains(&inputs.len()),
            "the sync or the exit notice may wake, and a late snapshot may follow: {inputs:?}"
        );
        for input in &inputs {
            assert!(
                input.contains("End: stopped directly by a user."),
                "every wake keeps the user-stop cause: {input}"
            );
            assert!(
                input.contains("Do not restart it unless the User asks"),
                "{input}"
            );
            assert!(
                input.contains("cannot be read with process_read"),
                "{input}"
            );
            assert!(!input.contains("SIGKILL"), "{input}");
            assert!(
                !input.contains("the Computer reconnected after the process ended"),
                "no wake falls back to the generic reason: {input}"
            );
        }
        let with_output: Vec<&String> = inputs
            .iter()
            .filter(|input| input.contains("late words"))
            .collect();
        assert_eq!(with_output.len(), 1, "the snapshot lands in one wake");
        assert!(
            with_output[0].contains("Its final output is below;"),
            "{:?}",
            with_output[0]
        );
        if inputs.len() == 2 {
            assert!(
                !inputs[0].contains("late words"),
                "the reconciled wake is appended before the late output: {inputs:?}"
            );
            assert!(
                inputs[1].contains("late words"),
                "the late output follows the reconciled wake: {inputs:?}"
            );
        }
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the terminal wake consumes the stop mark"
        );
    }

    /// A reconnect sync that records an ended session and the Computer's own
    /// exit notice both report the user stop; the exit notice's late snapshot
    /// is never dropped and both poll orders are covered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconnect_sync_and_the_exit_notice_keep_one_user_stop_cause() {
        reconnect_sync_ended_race(false).await;
        reconnect_sync_ended_race(true).await;
    }

    /// A sync that records a user stop reports it once as a reconciled wake
    /// but keeps the mark: the Computer's late confirmed exit notice must
    /// still report the same user-stop cause rather than its kill signal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_reconciled_end_keeps_the_stop_mark_for_the_late_confirmed_exit() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::on_sync(
            fixture.space.deps(),
            fixture.computer,
            vec![neha_computer::SyncedProcessSession {
                bot: fixture.bot.to_string(),
                owner_key: fixture.owner_key.clone(),
                session: "bg-1".to_owned(),
                pty: false,
                running: false,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: 0,
                stderr_cursor: 0,
            }],
        )
        .await;
        let first = fixture
            .wake_input("bg-1")
            .expect("the sync queues its reconciled wake");
        assert!(
            first.contains("End: stopped directly by a user."),
            "{first}"
        );
        assert!(!first.contains("SIGKILL"), "{first}");
        assert!(
            !first.contains("the Computer reconnected after the process ended"),
            "{first}"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a reconciled sync must leave the mark for a late confirmed exit"
        );
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("late words\n".to_owned()),
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            2,
            "the late confirmed exit appends its final output: {inputs:?}"
        );
        assert!(
            inputs[1].contains("late words"),
            "the late wake carries the final output: {inputs:?}"
        );
        assert!(
            inputs[1].contains("End: stopped directly by a user."),
            "the late wake keeps the user-stop cause: {inputs:?}"
        );
        assert!(
            !inputs[1].contains("SIGKILL"),
            "the kill signal is never reported: {inputs:?}"
        );
        assert!(
            !inputs[1].contains("the Computer reconnected after the process ended"),
            "the late wake keeps the user-stop story: {inputs:?}"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the mark"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
    }

    /// Closing the Space between the grace and the deferred write must record
    /// nothing: a Running row stays Running, no wake is queued, and in-memory
    /// session state keeps its active and user-stop entries.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_closed_plane_never_records_a_reconciled_end() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        plane
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            0,
        )
        .await;
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(row.status, BackgroundProcessStatus::Running);
        assert_eq!(row.exit_code, None);
        assert_eq!(row.exited_at, None);
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            0,
            "a closed plane queues no wake"
        );
        assert_eq!(
            plane.process_sessions().active(fixture.computer),
            1,
            "no half transition leaves the in-memory session inactive"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a closed plane consumes no user-stop mark"
        );
    }

    /// The other exit paths share the same close guard: a logout or fencing
    /// must never write a tombstone or wake after the plane closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_closed_plane_drops_exit_notices_without_writing() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let mut second = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the fixture row");
        second.session_id = "bg-2".to_owned();
        plane.store.insert_background_process(second).await.unwrap();
        plane
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(9),
                signal: None,
                stop_reason: None,
                snapshot: Some("late output\n".to_owned()),
            },
        )
        .await;
        super::wake_unregistered_exit(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the process ended before the Space registered it",
        )
        .await;
        super::on_sync(
            fixture.space.deps(),
            fixture.computer,
            vec![
                neha_computer::SyncedProcessSession {
                    bot: fixture.bot.to_string(),
                    owner_key: fixture.owner_key.clone(),
                    session: "bg-1".to_owned(),
                    pty: false,
                    running: true,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 50,
                    stderr_cursor: 7,
                },
                neha_computer::SyncedProcessSession {
                    bot: fixture.bot.to_string(),
                    owner_key: fixture.owner_key.clone(),
                    session: "bg-2".to_owned(),
                    pty: false,
                    running: false,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 3,
                    stderr_cursor: 0,
                },
            ],
        )
        .await;
        let sessions = plane.process_sessions();
        assert_eq!(
            sessions.active(fixture.computer),
            1,
            "a closed sync does not change the active count"
        );
        assert_eq!(
            sessions.model_cursors(fixture.computer, "bg-1"),
            (0, 0),
            "a closed sync does not reconcile read windows"
        );
        assert_eq!(
            sessions.active_background_sessions().len(),
            1,
            "a closed sync leaves active background sessions unchanged"
        );
        for session in ["bg-1", "bg-2"] {
            let row = plane
                .store
                .background_process(fixture.computer, session.to_owned())
                .await
                .unwrap()
                .expect("the row stays");
            assert_eq!(
                row.status,
                BackgroundProcessStatus::Running,
                "{session} is not written after close"
            );
            assert_eq!(
                fixture.wake_inputs(session).len(),
                0,
                "{session} queues no wake after close"
            );
        }
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "neither guard consumes the user-stop mark"
        );
    }

    /// A confirmed exit notice that arrives after the reconciler recorded the
    /// end fills in its real exit code and refreshes clients, without moving
    /// the recorded exit instant or adding a wake for its empty snapshot.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_exit_backfills_its_exit_code_and_keeps_the_recorded_exit_instant() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let ended = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(ended.status, BackgroundProcessStatus::Exited);
        assert_eq!(ended.exit_code, None);
        let exited_at = ended
            .exited_at
            .expect("the reconciled end records its instant");
        assert_eq!(fixture.wake_inputs("bg-1").len(), 1);
        let recorded = fixture.wake_input("bg-1").expect("the reconciled wake");
        assert!(
            recorded.contains("End: stopped directly by a user."),
            "{recorded}"
        );
        assert!(
            plane
                .process_sessions()
                .user_stop_reported(fixture.computer, "bg-1"),
            "the reconciled wake that reported the user stop is remembered"
        );
        let mut changes = plane.links.background_changes();
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let backfilled = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(backfilled.exit_code, Some(137));
        assert_eq!(
            backfilled.exited_at,
            Some(exited_at),
            "a backfill keeps the original exit instant"
        );
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            1,
            "a late notice with no final output adds no second wake"
        );
        assert!(
            matches!(changes.try_recv(), Ok((computer, Some(_))) if computer == fixture.computer),
            "a successful backfill refreshes clients"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the suppressed late notice still consumes the stop mark"
        );
    }

    /// A generic reconciled wake recorded before a stop mark was inserted is
    /// remembered as not reporting the user stop. The empty exit notice then
    /// adds one confirmed user-stop wake instead of suppressing the cause.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_generic_reconciled_wake_is_followed_by_a_user_stop_wake_for_a_late_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let generic = fixture
            .wake_input("bg-1")
            .expect("the generic reconciled wake");
        assert!(
            generic
                .contains("End: ended by the Computer (the Computer no longer holds this process)"),
            "{generic}"
        );
        assert!(!generic.contains("stopped directly by a user"), "{generic}");
        // Simulate a stop mark inserted after the generic reconciled wake was
        // built (the race the terminal gate now also prevents).
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        assert!(
            !plane
                .process_sessions()
                .user_stop_reported(fixture.computer, "bg-1"),
            "the generic wake did not report the new stop mark"
        );
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            2,
            "the generic wake and the user-stop supplement both exist: {inputs:?}"
        );
        assert!(
            inputs[0].contains("the Computer no longer holds this process"),
            "the generic reconciled wake stays first: {inputs:?}"
        );
        assert!(
            inputs[1].contains("End: stopped directly by a user."),
            "the confirmed supplement reports the user stop: {inputs:?}"
        );
        assert!(!inputs[1].contains("SIGKILL"), "{:?}", inputs[1]);
        assert!(
            !inputs[1].contains("the Computer no longer holds this process"),
            "{:?}",
            inputs[1]
        );
        assert!(
            inputs[1].contains("A background process you started has ended."),
            "the supplement is an ordinary confirmed end wake: {:?}",
            inputs[1]
        );
        assert!(
            !inputs[1].contains("final output is below"),
            "an empty snapshot promises no output below: {:?}",
            inputs[1]
        );
        assert!(
            !inputs[1].contains("Last output"),
            "an empty snapshot appends no output block: {:?}",
            inputs[1]
        );
        assert!(
            !inputs[1].contains("Its output is kept"),
            "a user-stop wake never promises output stays readable: {:?}",
            inputs[1]
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the supplement consumes the stop mark"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
    }

    /// A transient wake-append failure keeps the user-stop mark so a later
    /// notice reports the user stop instead of falling back to the kill
    /// signal. A conflicting command id makes the append fail deterministically.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_wake_append_keeps_the_user_stop_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the fixture row");
        let (command, _) = wake_command(fixture.computer, "bg-1", ENDED_WAKE_TAG);
        plane
            .store
            .append(crate::store::AppendRequest::new(
                command,
                "conflicting-fingerprint".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(row.acting_user_id),
                    json!({"message": Id::new(), "chat": row.chat_id, "text": "conflict"}),
                )],
            ))
            .await
            .unwrap();
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("last words\n".to_owned()),
            },
        )
        .await;
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "the transient append failure recorded no wake"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the user-stop mark survives a transient wake append failure"
        );
        // Replaying the same exit with an empty snapshot must not mistake the
        // blocked command for a recorded wake or consume the mark.
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "the continued conflict still records no wake"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a failed retry must not consume the user-stop mark"
        );
    }

    /// A row already ended without any recorded terminal wake (the previous
    /// append failed transiently or was lost) still gets one user-stop wake
    /// on the empty late notice, and consumes the mark only once that append
    /// settled.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_empty_exit_records_a_missing_terminal_wake_before_consuming_the_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        plane
            .store
            .mark_background_process_exited(fixture.computer, "bg-1".to_owned(), None, now_millis())
            .await
            .unwrap();
        assert!(
            !crate::bot::run::process_wake::terminal_wake_recorded(
                &plane,
                fixture.computer,
                "bg-1"
            )
            .await
            .unwrap(),
            "no terminal wake was recorded in this fixture"
        );
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let input = fixture
            .wake_input("bg-1")
            .expect("the missing terminal wake is recorded now");
        assert!(
            input.contains("A background process you started has ended."),
            "{input}"
        );
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(
            !input.contains("the Computer no longer holds this process"),
            "{input}"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the recorded wake consumes the mark"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
        // Repeating the empty late notice now sees the recorded terminal wake
        // and adds no second wake or mark change.
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some(" \n".to_owned()),
            },
        )
        .await;
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            1,
            "a recorded terminal wake suppresses the repeat"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the mark stays consumed"
        );
    }

    /// A duplicate confirmed exit after the first one consumed the stop mark
    /// reuses the deterministic `ended` wake id: it neither appends a second
    /// wake nor loses the original user-stop cause or exit code.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_duplicate_confirmed_exit_reuses_the_ended_wake_and_keeps_the_stop_cause() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(5),
                signal: None,
                stop_reason: None,
                snapshot: Some("first words\n".to_owned()),
            },
        )
        .await;
        let first = fixture.wake_input("bg-1").expect("the confirmed wake");
        assert!(
            first.contains("End: stopped directly by a user."),
            "{first}"
        );
        assert!(first.contains("first words"), "{first}");
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the mark"
        );
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("second words\n".to_owned()),
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            1,
            "a duplicate confirmed exit reuses the ended wake id: {inputs:?}"
        );
        assert_eq!(inputs[0], first, "the original wake is unchanged");
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(5), "the original exit code stays");
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
    }

    /// Two confirmed exit frames racing on the same session are serialized by
    /// the terminal gate: the later one sees the consumed mark and reuses the
    /// deterministic `ended` wake instead of appending a second wake.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_duplicate_confirmed_exits_share_one_user_stop_wake() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let ended = || neha_computer::SessionEnded {
            bot: fixture.bot.to_string(),
            run: Id::new().to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(fixture.owner_key.clone()),
            exit_code: Some(137),
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("dup words\n".to_owned()),
        };
        let (_, _) = tokio::join!(
            super::on_ended(fixture.space.deps(), fixture.computer, ended()),
            super::on_ended(fixture.space.deps(), fixture.computer, ended()),
        );
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            1,
            "the shared ended id appends one wake: {inputs:?}"
        );
        assert!(
            inputs[0].contains("End: stopped directly by a user."),
            "the single wake keeps the user-stop cause: {:?}",
            inputs[0]
        );
        assert!(inputs[0].contains("dup words"), "{:?}", inputs[0]);
        assert!(!inputs[0].contains("SIGKILL"), "{:?}", inputs[0]);
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the first confirmed exit consumed the mark"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
    }

    /// A completed reconciled end releases its token, while a later schedule
    /// still receives a fresh current token.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_finished_reconcile_releases_its_token() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        let sessions = plane.process_sessions();
        sessions.opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        sessions.background_ended(fixture.computer, "bg-1");
        let token = sessions.begin_reconcile(fixture.computer, "bg-1");
        assert!(sessions.reconcile_current(fixture.computer, "bg-1", token));
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        assert!(
            !sessions.reconcile_current(fixture.computer, "bg-1", token),
            "a completed reconcile releases its token"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        let next = sessions.begin_reconcile(fixture.computer, "bg-1");
        assert!(
            sessions.reconcile_current(fixture.computer, "bg-1", next),
            "a later schedule still gets a fresh current token"
        );
    }

    /// A late natural exit with real final output wakes once more in explicit
    /// late-output language: it does not repeat the end notice or promise the
    /// output stays readable through process_read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_natural_exit_wakes_with_late_output_language() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let first = fixture.wake_input("bg-1").expect("the reconciled wake");
        assert!(first.contains("A background process you started has ended."));
        assert!(!first.contains("final line"), "{first}");
        super::on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha_computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("final line\n".to_owned()),
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(inputs.len(), 2, "the late output adds one wake: {inputs:?}");
        let late = inputs
            .iter()
            .find(|input| input.contains("final line"))
            .expect("the late wake carries the final output");
        assert!(
            late.contains("arrived late, after its end was already recorded"),
            "{late}"
        );
        assert!(late.contains("End: exit code 0"), "{late}");
        assert!(
            !late.contains("A background process you started has ended."),
            "the late wake must not repeat the end notice: {late}"
        );
        assert!(
            !late.contains("Its output is kept"),
            "the late wake must not promise the output stays readable: {late}"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(0));
    }

    /// The exit notice may only add a tenth wake when it is the late-output
    /// supplement; ordinary confirmed and reconciled notices stay within the
    /// documented eight automatic wakes plus one final notice.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_late_output_wake_may_follow_a_reconciled_wake_at_the_budget_edge() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        for _ in 0..MAX_PROCESS_AUTO_WAKES {
            plane
                .store
                .bump_background_process_auto_wakes(fixture.computer, "bg-1".to_owned())
                .await
                .unwrap();
        }
        let ended = |stage, snapshot| crate::bot::run::process_wake::WakeKind::Ended {
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot,
            stage,
        };
        let reconciled = crate::bot::run::process_wake::enqueue(
            &plane,
            fixture.computer,
            "bg-1",
            ended(EndStage::Reconciled, None),
        )
        .await;
        assert!(
            matches!(reconciled, WakeOutcome::Queued(_)),
            "the reconciled end is the ninth wake"
        );
        let confirmed = crate::bot::run::process_wake::enqueue(
            &plane,
            fixture.computer,
            "bg-1",
            ended(EndStage::Confirmed, Some("x")),
        )
        .await;
        assert_eq!(
            confirmed,
            WakeOutcome::Refused,
            "an ordinary confirmed notice is not admitted after the ninth wake"
        );
        let late = crate::bot::run::process_wake::enqueue(
            &plane,
            fixture.computer,
            "bg-1",
            ended(EndStage::LateOutput, Some("late output\n")),
        )
        .await;
        assert!(
            matches!(late, WakeOutcome::Queued(_)),
            "the late-output supplement is admitted as the one exception"
        );
    }

    /// An exit that overtook its start answer records its user-stop handoff
    /// through wake_unregistered_exit and consumes the mark once recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn wake_unregistered_exit_reports_the_user_stop_for_an_early_exit() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        let active = plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        assert!(
            !active,
            "the early end marks the late-registered session inactive"
        );
        plane
            .store
            .mark_background_process_exited(
                fixture.computer,
                "bg-1".to_owned(),
                Some(0),
                now_millis(),
            )
            .await
            .unwrap();
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        super::wake_unregistered_exit(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the process ended before the Space registered it",
        )
        .await;
        let input = fixture
            .wake_input("bg-1")
            .expect("the unregistered exit wake is queued");
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(
            input.contains("Do not restart it unless the User asks"),
            "{input}"
        );
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the recorded wake consumes the stop mark"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(0));
    }

    /// Without a user-stop mark, an unregistered early exit wakes with the
    /// registration reason and never promises output the wake does not carry.
    #[tokio::test(flavor = "multi_thread")]
    async fn wake_unregistered_exit_reports_its_reason_without_a_stop_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane
            .store
            .mark_background_process_exited(
                fixture.computer,
                "bg-1".to_owned(),
                Some(0),
                now_millis(),
            )
            .await
            .unwrap();
        super::wake_unregistered_exit(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the process ended before the Space registered it",
        )
        .await;
        let input = fixture
            .wake_input("bg-1")
            .expect("the unregistered exit wake is queued");
        assert!(
            input.contains(
                "End: ended by the Computer (the process ended before the Space registered it)"
            ),
            "{input}"
        );
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(!input.contains("process_read"), "{input}");
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(0));
    }

    /// A reconnect sync that omits a registered background session clears its
    /// active count immediately, so calibration and a repeated sync during the
    /// grace neither report it as work nor schedule another reconciling end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_missing_end_clears_active_state_before_the_grace_expires() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_millis(1));
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        assert_eq!(plane.process_sessions().active(fixture.computer), 1);
        super::on_sync(fixture.space.deps(), fixture.computer, Vec::new()).await;
        assert_eq!(
            plane.process_sessions().active(fixture.computer),
            0,
            "the missing session stops counting as active during the grace"
        );
        assert!(
            plane
                .process_sessions()
                .active_background_sessions()
                .is_empty(),
            "calibration cannot count the missing session during the grace"
        );
        super::on_sync(fixture.space.deps(), fixture.computer, Vec::new()).await;
        let inputs = wait_for_wake_inputs(&fixture, "bg-1", 1).await;
        assert_eq!(inputs.len(), 1, "the missing end wakes once: {inputs:?}");
        assert!(
            inputs[0].contains("the Computer no longer holds this process"),
            "{}",
            inputs[0]
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
    }

    /// A running sync that arrives during the reconcile grace cancels the
    /// pending deferred end: after the grace the row stays Running, no wake
    /// is queued, and the session remains counted as active work.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_sync_cancels_a_pending_reconcile_before_the_grace_expires() {
        let fixture = WakeFixture::open(true).await;
        let plane = Arc::clone(&fixture.space.plane);
        let sessions = plane.process_sessions();
        sessions.set_reconcile_exit_grace(Duration::from_millis(60));
        sessions.opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        assert_eq!(sessions.active(fixture.computer), 1);
        let finished_before = sessions.reconcile_finished_count();
        // A missing sync schedules the deferred reconciled end and stops
        // counting the session active while the grace runs.
        super::on_sync(fixture.space.deps(), fixture.computer, Vec::new()).await;
        assert_eq!(sessions.active(fixture.computer), 0);
        // The Computer reconnects and reports the session still running well
        // inside the grace; the pending end must be invalidated and the
        // session counted active again.
        super::on_sync(
            fixture.space.deps(),
            fixture.computer,
            vec![neha_computer::SyncedProcessSession {
                bot: fixture.bot.to_string(),
                owner_key: fixture.owner_key.clone(),
                session: "bg-1".to_owned(),
                pty: false,
                running: true,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: 0,
                stderr_cursor: 0,
            }],
        )
        .await;
        assert_eq!(sessions.active(fixture.computer), 1);
        // Wait for the deferred task to run and release its guard; a bounded
        // timeout turns a stuck/missing task into a failure instead of a
        // timing-dependent pass.
        tokio::time::timeout(
            Duration::from_secs(5),
            sessions.wait_for_reconcile_finished(finished_before + 1),
        )
        .await
        .expect("the deferred reconcile ran and finished");
        assert_eq!(
            sessions.reconcile_finished_count(),
            finished_before + 1,
            "exactly the scheduled deferred reconcile finished"
        );
        assert_eq!(
            sessions.active(fixture.computer),
            1,
            "the running sync keeps the session active"
        );
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "an active session is never tombstoned by a reconcile"
        );
        // A fresh token after the running sync also cannot write: the
        // reconciled end checks that the session is not active again.
        let fresh_after_sync = sessions.begin_reconcile(fixture.computer, "bg-1");
        super::finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            fresh_after_sync,
        )
        .await;
        assert_eq!(
            sessions.active(fixture.computer),
            1,
            "the session stays active work"
        );
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "the stale reconcile queues no exit wake"
        );
        let row = plane
            .store
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(
            row.status,
            BackgroundProcessStatus::Running,
            "the running session is not tombstoned"
        );
    }

    /// The bounded event queue protects the socket, but an exit must still land
    /// when the queue is full: the read loop hands it to this off-queue path.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exit_the_event_queue_could_not_take_is_applied_off_queue() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        plane
            .store
            .insert_background_process(row(
                computer,
                bot,
                chat,
                acting,
                &owner,
                "bg-off-queue",
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
        let scope = super::EventScope::from_deps(&running.server.run_deps());
        super::apply_exit_off_queue(
            scope,
            computer,
            neha_computer::SessionEnded {
                bot: bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-off-queue".to_owned(),
                owner_key: Some(owner),
                exit_code: Some(2),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let ended = plane
            .store
            .background_process(computer, "bg-off-queue".to_owned())
            .await
            .unwrap()
            .expect("the row stays as a tombstone");
        assert_eq!(ended.status, BackgroundProcessStatus::Exited);
        assert_eq!(ended.exit_code, Some(2), "the off-queue exit is applied");
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_scoped_cascade_never_stops_another_owners_process() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let (chat_a, acting_a) = (Id::new(), Id::new());
        let (chat_b, acting_b) = (Id::new(), Id::new());
        let owner_a = owner_key(chat_a, None, acting_a);
        let owner_b = owner_key(chat_b, None, acting_b);
        for (chat, acting, owner, session) in [
            (chat_a, acting_a, &owner_a, "a-1"),
            (chat_b, acting_b, &owner_b, "b-1"),
        ] {
            plane
                .store
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
        }
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
        plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::PROCESS_BACKGROUND_VERSION,
            None,
        );
        let selected = plane
            .store
            .background_process(computer, "a-1".to_owned())
            .await
            .unwrap()
            .expect("the selected row");
        cleanup(&plane).cascade(vec![selected]).await;
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
            .await
            .expect("the Computer hears the scope")
            .expect("the link stays open");
        match frame {
            HostFrame::ProcessStopScope {
                bot: stopped_bot,
                owner_key,
                session,
            } => {
                assert_eq!(stopped_bot, bot.to_string());
                assert_eq!(
                    owner_key,
                    Some(owner_a.clone()),
                    "the scope names the owner whose rows this cascade deletes"
                );
                assert_eq!(session, None);
            }
            other => panic!("expected a scoped stop, got {other:?}"),
        }
        assert!(
            plane
                .store
                .background_process(computer, "a-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "the selected owner's row is gone"
        );
        assert!(
            plane
                .store
                .background_process(computer, "b-1".to_owned())
                .await
                .unwrap()
                .is_some(),
            "another owner's process on the same Bot and Computer survives"
        );
        running.shutdown().await;
    }

    /// Clearing a spent wake budget is one targeted UPDATE: a concurrent exit
    /// or cascade must never be overwritten by a stale full-row snapshot, and a
    /// deleted process must not be recreated as running without its secrets.
    #[tokio::test(flavor = "multi_thread")]
    async fn clearing_a_spent_wake_budget_never_resurrects_a_process() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        // One human Message answers every process in its ownership domain,
        // whichever Bot started it.
        for (row_bot, session, wakes) in [(bot, "bg-1", 8), (other_bot, "bg-2", 8)] {
            let mut process = row(
                computer,
                row_bot,
                chat,
                acting,
                &owner,
                session,
                BackgroundProcessStatus::Running,
            );
            process.consecutive_auto_wakes = wakes;
            plane
                .store
                .insert_background_process(process)
                .await
                .unwrap();
        }
        clear_auto_wakes(plane.store.as_ref(), chat, None, acting).await;
        for (session, wakes) in [("bg-1", 8), ("bg-2", 8)] {
            let process = plane
                .store
                .background_process(computer, session.to_owned())
                .await
                .unwrap()
                .expect("a running process stays readable");
            assert_eq!(
                process.consecutive_auto_wakes, 0,
                "{session} starts a fresh budget ({wakes} spent before)"
            );
        }
        plane
            .store
            .mark_background_process_exited(computer, "bg-1".to_owned(), Some(3), now_millis())
            .await
            .unwrap();
        clear_auto_wakes(plane.store.as_ref(), chat, None, acting).await;
        let after = plane
            .store
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("an exited tombstone stays readable");
        assert_eq!(
            after.status,
            BackgroundProcessStatus::Exited,
            "the counter reset must not return an exited process to running"
        );
        assert_eq!(after.exit_code, Some(3));

        plane
            .store
            .delete_background_process(computer, "bg-1".to_owned())
            .await
            .unwrap();
        clear_auto_wakes(plane.store.as_ref(), chat, None, acting).await;
        assert!(
            plane
                .store
                .background_process(computer, "bg-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "a deleted process is not recreated by the counter reset"
        );
        running.shutdown().await;
    }

    /// The durable row records the generation the Computer's reply names, so a
    /// fired frame for an older watch cannot disarm the current one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_real_watch_generation_is_stored_and_cleared_by_id() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        plane
            .store
            .insert_background_process(row(
                computer,
                bot,
                chat,
                acting,
                &owner,
                "bg-1",
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
        record_watch_request(&plane, computer, "bg-1", Some(7), Some(20), Some(300)).await;
        let armed = plane
            .store
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (armed.watch_id, armed.watch_idle_secs, armed.watch_max_secs),
            (Some(7), Some(20), Some(300))
        );
        record_watch_request(&plane, computer, "bg-1", Some(8), Some(40), Some(900)).await;
        assert_eq!(
            plane
                .store
                .clear_background_process_watch(computer, "bg-1".to_owned(), 7)
                .await
                .unwrap(),
            0,
            "a late frame for the old generation changes nothing"
        );
        assert_eq!(
            plane
                .store
                .clear_background_process_watch(computer, "bg-1".to_owned(), 8)
                .await
                .unwrap(),
            1
        );
        let cleared = plane
            .store
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                cleared.watch_id,
                cleared.watch_idle_secs,
                cleared.watch_max_secs
            ),
            (None, None, None)
        );
        running.shutdown().await;
    }

    /// The fired-watch lookup and the buffering are not one atomic step: a
    /// start can insert and flush in between. The buffered notice must survive
    /// that window and be consumed exactly once when the row appears.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_early_watch_survives_the_start_flush_window() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        plane.process_sessions().note_early_watch(
            computer,
            "bg-1",
            7,
            neha_computer::WatchReason::Idle,
            Some("waiting"),
        );
        // No row yet: the second look must leave the notice queued.
        flush_early_watch_if_recorded(&plane, computer, "bg-1").await;
        assert!(
            plane
                .process_sessions()
                .take_early_watch(computer, "bg-1")
                .is_some(),
            "an early watch is not dropped while the row is missing"
        );
        plane.process_sessions().note_early_watch(
            computer,
            "bg-1",
            7,
            neha_computer::WatchReason::Idle,
            Some("waiting"),
        );
        let mut row = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "bg-1",
            BackgroundProcessStatus::Running,
        );
        row.watch_id = Some(7);
        row.watch_idle_secs = Some(5);
        row.watch_max_secs = Some(10);
        plane.store.insert_background_process(row).await.unwrap();
        flush_early_watch_if_recorded(&plane, computer, "bg-1").await;
        assert!(
            plane
                .process_sessions()
                .take_early_watch(computer, "bg-1")
                .is_none(),
            "the start's flush consumes the notice exactly once"
        );
        let cleared = plane
            .store
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                cleared.watch_id,
                cleared.watch_idle_secs,
                cleared.watch_max_secs
            ),
            (None, None, None),
            "the spent generation is cleared after the wake"
        );
        running.shutdown().await;
    }
    #[test]
    fn the_owner_key_names_the_whole_ownership_domain() {
        let chat = Id::new();
        let thread = Id::new();
        let acting = Id::new();
        let key = owner_key(chat, None, acting);
        assert_eq!(key, owner_key(chat, None, acting), "derivation is stable");
        assert_eq!(key.len(), 64, "the key is sha256 rendered as hex");
        assert!(
            key.chars().all(|character| character.is_ascii_hexdigit()),
            "the key is hex"
        );
        assert_ne!(
            key,
            owner_key(chat, Some(thread), acting),
            "a Group Thread is a different domain"
        );
        assert_ne!(key, owner_key(chat, None, Id::new()), "the acting User");
        assert_ne!(key, owner_key(Id::new(), None, acting), "the Conversation");
    }

    #[test]
    fn a_stored_label_and_command_lose_control_and_bidi_characters() {
        let text = format!("safe\u{1b}[31m\u{202e}text\u{2066}\nnl{}", "x".repeat(80));
        let cleaned = clean_text(&text, 64);
        assert!(!cleaned.contains('\u{1b}'), "{cleaned:?}");
        assert!(!cleaned.chars().any(super::is_bidi_control));
        assert!(!cleaned.contains('\n'));
        assert_eq!(cleaned.chars().count(), 64, "the bound is in characters");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cascade_deletes_rows_and_sealed_launch_rules() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        let session = "bg-1";
        plane
            .store
            .insert_background_process(row(
                computer,
                bot,
                chat,
                acting,
                &owner,
                session,
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
        let launch = Arc::new(LaunchSecrets {
            token: Some("run-token".to_owned()),
            values: vec!["vault-value".to_owned()],
        });
        store_launch_secrets(&plane.secrets, computer, session, &launch)
            .await
            .unwrap();
        plane.process_sessions().opened_background(
            computer,
            bot,
            &owner,
            session,
            Some(Arc::clone(&launch)),
        );
        assert!(
            plane
                .process_sessions()
                .launch_secrets(computer, session)
                .is_some()
        );

        cleanup(&plane).bot(bot).await;

        assert!(
            plane
                .store
                .background_processes_for_bot(bot)
                .await
                .unwrap()
                .is_empty(),
            "the durable row is gone"
        );
        assert!(
            load_launch_secrets(&plane.secrets, computer, session)
                .await
                .is_none(),
            "the sealed launch rules are gone"
        );
        assert!(
            plane
                .process_sessions()
                .launch_secrets(computer, session)
                .is_none(),
            "the read window is gone"
        );
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_user_message_clears_only_its_own_wake_budget() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        let other_owner = owner_key(chat, None, Id::new());
        let mut mine = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "bg-1",
            BackgroundProcessStatus::Running,
        );
        mine.consecutive_auto_wakes = 8;
        let mut theirs = row(
            computer,
            bot,
            chat,
            acting,
            &other_owner,
            "bg-2",
            BackgroundProcessStatus::Running,
        );
        theirs.consecutive_auto_wakes = 5;
        plane.store.insert_background_process(mine).await.unwrap();
        plane.store.insert_background_process(theirs).await.unwrap();

        clear_auto_wakes(plane.store.as_ref(), chat, None, acting).await;

        let mine = plane
            .store
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mine.consecutive_auto_wakes, 0, "a human Message resets");
        let theirs = plane
            .store
            .background_process(computer, "bg-2".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            theirs.consecutive_auto_wakes, 5,
            "another owner's process keeps its spent budget"
        );
        running.shutdown().await;
    }

    /// Each cascade entry names its own rows: a Conversation's processes, one
    /// Bot's processes on one Computer, one acting User's processes, or one
    /// Computer's processes. A broader cleanup must never leave a sibling
    /// behind, and a narrower one must not take it.
    /// When a Worker drains or runs out of credit, the processes it ran can
    /// never be resumed: their rows and sealed rules leave with the Worker.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drained_computer_reaps_its_background_rows_and_secrets() {
        let (_dir, running, plane) = space().await;
        let deps = super::EventScope::from_deps(&running.server.run_deps())
            .upgrade()
            .expect("the test Space's dependencies are alive");
        let computer = Id::new();
        let other = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        for (target, session) in [(computer, "bg-1"), (other, "bg-2")] {
            plane
                .store
                .insert_background_process(row(
                    target,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
            store_launch_secrets(&plane.secrets, target, session, &LaunchSecrets::default())
                .await
                .unwrap();
        }

        reap_computer(&deps, computer, "the Hosted Computer was stopped").await;

        assert!(
            plane
                .store
                .background_process(computer, "bg-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "the drained Computer's process row is gone"
        );
        assert!(
            load_launch_secrets(&plane.secrets, computer, "bg-1")
                .await
                .is_none(),
            "its sealed launch rules are gone"
        );
        assert!(
            plane
                .store
                .background_process(other, "bg-2".to_owned())
                .await
                .unwrap()
                .is_some(),
            "another Computer's process stays"
        );
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_cascade_entry_scopes_exactly_its_own_rows() {
        let (_dir, running, plane) = space().await;
        let c1 = Id::new();
        let c2 = Id::new();
        let b1 = Id::new();
        let b2 = Id::new();
        let ch1 = Id::new();
        let ch2 = Id::new();
        let u1 = Id::new();
        let u2 = Id::new();
        let o1 = owner_key(ch1, None, u1);
        let o2 = owner_key(ch2, None, u2);
        let rows = || {
            vec![
                row(c1, b1, ch1, u1, &o1, "s1", BackgroundProcessStatus::Running),
                row(c1, b1, ch2, u2, &o2, "s2", BackgroundProcessStatus::Running),
                row(c2, b2, ch1, u1, &o1, "s3", BackgroundProcessStatus::Running),
            ]
        };
        let remaining = |plane: Arc<crate::bot::process_sessions::EventPlane>| async move {
            let all = plane.store.background_processes_all().await.unwrap();
            all.into_iter()
                .map(|row| row.session_id)
                .collect::<Vec<_>>()
        };
        let insert = |plane: Arc<crate::bot::process_sessions::EventPlane>,
                      rows: Vec<BackgroundProcessRow>| async move {
            for row in rows {
                plane.store.insert_background_process(row).await.unwrap();
            }
        };

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).chat(ch1).await;
        assert_eq!(
            remaining(Arc::clone(&plane)).await,
            vec!["s2".to_owned()],
            "a Board or Group cascade takes only its Conversation's processes"
        );

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).bot_on_computer(b1, c1).await;
        assert_eq!(
            remaining(Arc::clone(&plane)).await,
            vec!["s3".to_owned()],
            "a Bot move or narrowed access takes only that Bot on that Computer"
        );

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).acting_user(u1).await;
        assert_eq!(
            remaining(Arc::clone(&plane)).await,
            vec!["s2".to_owned()],
            "a Member's departure takes every process their access authorized"
        );

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).computer(c2).await;
        let left = remaining(Arc::clone(&plane)).await;
        assert!(
            !left.contains(&"s3".to_owned())
                && left.contains(&"s1".to_owned())
                && left.contains(&"s2".to_owned()),
            "a Computer reset, stop, or delete takes only that Computer: {left:?}"
        );
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_hosted_process_and_its_secrets_are_reaped() {
        // The live server starts a 250ms background sweep. That sweep races
        // this case's explicit sweep, and can remove the row before the test
        // stores its secrets, leaving them behind. Exercise the same plane
        // stores through the command fixture, without the periodic sweeper.
        let space = TestSpace::open().await;
        let plane = Arc::clone(&space.plane);
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        let mut expired = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "expired",
            BackgroundProcessStatus::Running,
        );
        expired.expires_at = Some(now_millis() - 1_000);
        let mut live = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "live",
            BackgroundProcessStatus::Running,
        );
        live.expires_at = Some(now_millis() + 3_600_000);
        let mut old_exit = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "old-exit",
            BackgroundProcessStatus::Exited,
        );
        old_exit.exited_at = Some(now_millis() - 3_600_000);
        let mut new_exit = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "new-exit",
            BackgroundProcessStatus::Exited,
        );
        new_exit.exited_at = Some(now_millis());
        for row in [expired, live, old_exit, new_exit] {
            plane.store.insert_background_process(row).await.unwrap();
        }
        store_launch_secrets(
            &plane.secrets,
            computer,
            "expired",
            &LaunchSecrets::default(),
        )
        .await
        .unwrap();

        sweep(Arc::clone(&plane)).await;

        assert!(
            plane
                .store
                .background_process(computer, "expired".to_owned())
                .await
                .unwrap()
                .is_none(),
            "a Hosted lifetime that ran out is reaped"
        );
        assert!(
            load_launch_secrets(&plane.secrets, computer, "expired")
                .await
                .is_none(),
            "its sealed launch rules leave with it"
        );
        assert!(
            plane
                .store
                .background_process(computer, "live".to_owned())
                .await
                .unwrap()
                .is_some(),
            "a process still inside its lifetime stays"
        );
        assert!(
            plane
                .store
                .background_process(computer, "old-exit".to_owned())
                .await
                .unwrap()
                .is_none(),
            "an exited tombstone past retention is reaped"
        );
        assert!(
            plane
                .store
                .background_process(computer, "new-exit".to_owned())
                .await
                .unwrap()
                .is_some(),
            "a fresh tombstone keeps the final exit readable"
        );
        delete_launch_secrets(&plane.secrets, computer, "live").await;
    }
}
