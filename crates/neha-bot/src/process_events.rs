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
//! [`ProcessSessions`]: crate::process_sessions::ProcessSessions

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use neha::coding_conversation::{
    CodingAgentKind, CodingConversationTurn, CodingTurnStatus, detect_coding_agent_command,
};
use neha::computer::ProcessInfo;
use neha::computer::{SessionEnded, SessionEvent, SyncedProcessSession};
use neha::id::Id;
use neha::vault::SecretString;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::UnboundedReceiver;
use zeroize::Zeroizing;

use crate::ports::{BotHost, BotLinksPort, BotSecrets, PlaneHolder};
use crate::process_sessions::{LaunchSecrets, ProcessSessions};
use crate::run::conversation::{clear_transient_live_fields, fit_turn, scrub_turn, snapshot_json};
use crate::run::process_wake::{EndStage, WakeOutcome, has_final_output};
use futures_util::future::BoxFuture;
use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

/// Re-evaluates bound Board Tasks in one Thread after a `notify_on_exit`
/// background process ends or is removed without appending a wake Run.
pub trait BoardTaskSettler: Send + Sync {
    /// Settles or rebinds any bound Board Tasks in `(chat, thread)`.
    fn settle_thread_tasks<'a>(&'a self, chat: Id, thread: Id)
    -> BoxFuture<'a, Result<(), String>>;
}

impl BoardTaskSettler for Arc<dyn BotHost> {
    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> BoxFuture<'a, Result<(), String>> {
        BotHost::settle_thread_tasks(self.as_ref(), chat, thread)
    }
}

/// The most writes one Computer's event worker may have queued.
///
/// The read loop must never await a database write: a full queue drops soft
/// observations (a watch, a sync) and keeps the terminal exits that carry the
/// final state. Sixty-four events is far more than a healthy channel produces
/// between two reads of one Computer.
pub const EVENT_QUEUE: usize = 64;

/// The named-secret prefix one background process's launch rules use.
const LAUNCH_SECRET_PREFIX: &str = "bg_proc:";

/// Why a wake reports a background process a person stopped from a client.
///
/// The stop command marks the session before telling the Computer to end it;
/// the exit, reconnect sync, and calibration paths turn that mark into this
/// stop reason instead of reporting the Computer's kill signal as the cause.
pub const USER_STOPPED_REASON: &str = "stopped_by_user";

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
pub const RECONCILE_EXIT_GRACE: Duration = Duration::from_millis(3_000);

/// The most characters one stored command summary keeps.
pub const MAX_SUMMARY_CHARS: usize = 512;

/// The longest label the Space stores, matching the tool's own bound.
pub const MAX_LABEL_CHARS: usize = 64;

/// One event the WebSocket read loop hands its per-Computer worker.
pub enum PendingEvent {
    /// A session's process ended.
    Ended(SessionEnded),
    /// A one-shot silence watch fired.
    WatchFired(neha::computer::WatchFired),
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
pub struct EventScope {
    plane: Weak<PlaneHolder>,
    home_lock: Weak<dyn std::any::Any + Send + Sync>,
    model: Weak<dyn crate::ports::BotModelPort>,
    tool_timeout: std::time::Duration,
}

impl EventScope {
    /// Captures the weak parts of one Run dependency bundle.
    pub fn from_deps(deps: &crate::run::RunDeps) -> Self {
        Self {
            plane: Arc::downgrade(&deps.plane),
            home_lock: Arc::downgrade(&deps._home_lock),
            model: Arc::downgrade(&deps.model),
            tool_timeout: deps.tool_timeout,
        }
    }

    /// Rebuilds the Run dependencies, when the Space they belong to still
    /// exists.
    pub fn upgrade(&self) -> Option<crate::run::RunDeps> {
        Some(crate::run::RunDeps {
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
pub fn launch_secret_name(computer: Id, session: &str) -> String {
    format!("{LAUNCH_SECRET_PREFIX}{computer}:{session}")
}

/// Derives the deterministic ownership key of a background process.
///
/// The fields are the Conversation, the Group Thread it runs in (empty for a
/// Chat or a standalone Board), and the acting User. The model cannot choose
/// any of them, so it cannot address another User's background process even
/// when the same Bot serves both.
pub fn owner_key(chat: Id, thread: Option<Id>, acting: Id) -> String {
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
pub fn clean_text(text: &str, max_chars: usize) -> String {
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

/// Returns the current Unix time in milliseconds, the record's column unit,
/// read from the Space's injected clock.
fn now_millis(plane: &PlaneHolder) -> i64 {
    plane.expiry.clock().now().as_microseconds() / 1_000
}

/// The injected background exit write failures by session, for tests.
#[cfg(any(test, feature = "test-support"))]
static EXIT_WRITE_FAILURES: std::sync::Mutex<
    Option<std::collections::HashMap<(Id, String), usize>>,
> = std::sync::Mutex::new(None);

/// Makes the next background exit write of one session fail, for tests.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_background_exit_write_for_test(computer: Id, session: &str) {
    let mut failures = EXIT_WRITE_FAILURES.lock().expect("exit write failure lock");
    failures
        .get_or_insert_with(std::collections::HashMap::new)
        .insert((computer, session.to_owned()), 1);
}

/// Consumes one injected background exit write failure, when armed.
#[cfg(any(test, feature = "test-support"))]
fn take_background_exit_write_failure(computer: Id, session: &str) -> bool {
    let mut failures = EXIT_WRITE_FAILURES.lock().expect("exit write failure lock");
    let Some(failures) = failures.as_mut() else {
        return false;
    };
    let key = (computer, session.to_owned());
    let Some(count) = failures.get_mut(&key) else {
        return false;
    };
    *count -= 1;
    if *count == 0 {
        failures.remove(&key);
    }
    true
}

/// Records one background process's exit, honoring the test-only failure
/// injection.
async fn record_background_exit(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
    exit_code: Option<i32>,
) -> Result<(), neha_record::store::StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if take_background_exit_write_failure(computer, session) {
        return Err(neha_record::store::StoreError::Database(
            "injected background exit write failure".to_owned(),
        ));
    }
    plane
        .store
        .processes()
        .mark_background_process_exited(computer, session.to_owned(), exit_code, now_millis(plane))
        .await
}

/// The launch rules as they are sealed at rest.
///
/// The fields are exactly [`LaunchSecrets`]'s; a separate wire shape keeps the
/// stored format from following an in-memory refactor.
#[derive(Serialize, Deserialize)]
struct StoredLaunchSecrets {
    #[serde(default)]
    token: Option<SecretString>,
    #[serde(default)]
    values: Vec<SecretString>,
}

/// Seals one session's launch rules under its named secret.
pub async fn store_launch_secrets(
    secrets: &dyn BotSecrets,
    computer: Id,
    session: &str,
    launch: &LaunchSecrets,
) -> Result<(), String> {
    let stored = StoredLaunchSecrets {
        token: launch.token.clone(),
        values: launch.values.clone(),
    };
    let bytes = Zeroizing::new(serde_json::to_vec(&stored).map_err(|error| error.to_string())?);
    secrets
        .put_named_secret(&launch_secret_name(computer, session), bytes.as_slice())
        .await
        .map_err(|error| error.to_string())
}

/// Loads one session's launch rules, when they can still be read.
///
/// `None` is a fail-closed answer: the Space cannot name every value the
/// process holds, so its output must be withheld instead of answered.
pub async fn load_launch_secrets(
    secrets: &dyn BotSecrets,
    computer: Id,
    session: &str,
) -> Option<Arc<LaunchSecrets>> {
    let text = Zeroizing::new(
        secrets
            .get_named_secret(&launch_secret_name(computer, session))
            .await
            .ok()
            .flatten()?,
    );
    let stored: StoredLaunchSecrets = serde_json::from_str(text.as_str()).ok()?;
    Some(Arc::new(LaunchSecrets {
        token: stored.token,
        values: stored.values,
    }))
}

/// Removes one session's sealed launch rules. Returns `true` when the delete
/// succeeded so callers know whether to retry on a later sweep.
pub async fn delete_launch_secrets(secrets: &dyn BotSecrets, computer: Id, session: &str) -> bool {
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
        return false;
    }
    true
}

const CAPTURE_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];

/// Whether a conversation-capture read error is permanent and should not retry.
fn is_permanent_capture_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("has no session ")
        || lower.contains("unknown session")
        || lower.contains("no such session")
        || lower.contains("not found")
        || lower.contains("does not run a recognized coding agent")
        || lower.contains("not a recognized coding agent")
}

/// Returns the coding agent one background row drives, when any.
pub(crate) fn coding_agent_kind(row: &BackgroundProcessRow) -> Option<CodingAgentKind> {
    row.agent_tool
        .as_deref()
        .and_then(CodingAgentKind::parse)
        .or_else(|| detect_coding_agent_command(&row.command_summary))
}

/// Schedules the scrubbed conversation capture of one exiting process.
///
/// The capture runs in its own short task so the exit path's per-session
/// terminal gate is never held across the Computer's stream parse or the Vault
/// read. Only a recognized coding agent is considered, and a row that already
/// carries a snapshot is left alone. Every missing precondition keeps the
/// snapshot absent: no online session, no launch rules, or no verifiable
/// scrubber means nothing is written.
pub fn schedule_conversation_capture(
    scope: EventScope,
    computer: Id,
    row: BackgroundProcessRow,
    stopped: bool,
) {
    if row.conversation_snapshot.is_some() || coding_agent_kind(&row).is_none() {
        return;
    }
    tokio::spawn(async move {
        let Some(deps) = scope.upgrade() else {
            return;
        };
        capture_conversation(&deps, computer, row, stopped).await;
    });
}

/// One exit capture's scrubbed, bounded turn and its serialized snapshot.
struct PreparedConversation {
    turn: CodingConversationTurn,
    snapshot: String,
}

/// Reads one coding agent's conversation turn from its Computer.
///
/// Transient errors retry up to twice with short backoff when `retries` is
/// true; permanent errors, older Computers without the capability, and a
/// non-coding session stop immediately.
async fn fetch_conversation_turn(
    deps: &crate::run::RunDeps,
    computer: Id,
    row: &BackgroundProcessRow,
    retries: bool,
) -> Option<CodingConversationTurn> {
    let plane = &deps.plane;
    let mut attempt = 0;
    loop {
        match plane
            .links
            .process_conversation(computer, row.bot_id, &row.owner_key, &row.session_id)
            .await
        {
            Ok(Some(turn)) => return Some(turn),
            Ok(None) => return None,
            Err(error) => {
                if plane.is_closed()
                    || !retries
                    || is_permanent_capture_error(&error)
                    || attempt >= CAPTURE_RETRY_DELAYS.len()
                {
                    tracing::debug!(
                        target: "neha::process",
                        event = "process.conversation_unavailable",
                        computer = %computer,
                        error = %error,
                        "a coding agent's conversation could not be read for capture"
                    );
                    return None;
                }
                plane.clock().sleep(CAPTURE_RETRY_DELAYS[attempt]).await;
                attempt += 1;
                if plane.is_closed() {
                    return None;
                }
            }
        }
    }
}

/// Scrubs and bounds one captured turn before it is stored or delivered.
async fn prepare_captured_turn(
    deps: &crate::run::RunDeps,
    computer: Id,
    row: &BackgroundProcessRow,
    stopped: bool,
    turn: CodingConversationTurn,
) -> Option<PreparedConversation> {
    let plane = &deps.plane;
    let launch = match plane
        .process_sessions()
        .launch_secrets(computer, &row.session_id)
    {
        Some(launch) => Some(launch),
        None => load_launch_secrets(plane.secrets.as_ref(), computer, &row.session_id).await,
    };
    let launch = launch?;
    let scrubber = crate::run::redaction::inspect_scrubber(
        &plane.state,
        plane.store.backend(),
        Some(plane.secrets.as_ref()),
        row.acting_user_id,
        computer,
        &launch,
    )
    .await?;
    let mut turn = turn;
    if let Some(kind) = coding_agent_kind(row) {
        neha::coding_conversation::sanitize_turn_prompt(kind, &mut turn, &row.command_summary);
    }
    let (turn, snapshot) = captured_turn(&turn, Some(&scrubber), true, stopped)?;
    Some(PreparedConversation { turn, snapshot })
}

/// Persists one prepared conversation snapshot on its background row.
async fn store_captured_conversation(
    deps: &crate::run::RunDeps,
    computer: Id,
    row: &BackgroundProcessRow,
    prepared: PreparedConversation,
) {
    let plane = &deps.plane;
    let agent_session_id = prepared.turn.agent_session_id.clone();
    if let Err(error) = plane
        .store
        .processes()
        .set_background_conversation(
            computer,
            row.session_id.clone(),
            agent_session_id,
            Some(prepared.snapshot),
        )
        .await
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.conversation_write_failed",
            computer = %computer,
            error = %error,
            "a coding agent's conversation snapshot could not be recorded"
        );
    } else {
        // Notify readers whenever a snapshot lands so the session id and
        // `conversation_available` status refresh without waiting for a poll.
        plane
            .links
            .notify_background_changed(computer, Some(row.acting_user_id));
    }
}

/// Captures one exited coding agent's scrubbed conversation into its row.
///
/// The launch rules and the current + historical Vault values are resolved
/// before anything is written: when either cannot be named, the answers stay
/// withheld instead of storing a partial scrub. Transient read errors (such as
/// a brief channel reconnect) retry up to twice with short backoff; permanent
/// errors and older Computers without the capability stop immediately.
pub async fn capture_conversation(
    deps: &crate::run::RunDeps,
    computer: Id,
    row: BackgroundProcessRow,
    stopped: bool,
) {
    let plane = &deps.plane;
    if plane.is_closed() || coding_agent_kind(&row).is_none() {
        return;
    }
    let Some(turn) = fetch_conversation_turn(deps, computer, &row, true).await else {
        return;
    };
    let Some(prepared) = prepare_captured_turn(deps, computer, &row, stopped, turn).await else {
        return;
    };
    store_captured_conversation(deps, computer, &row, prepared).await;
}

/// Captures one exiting coding agent's turn before its exit wake is queued.
///
/// One inline attempt lets the wake deliver the refined replies and session
/// id; a transient read failure schedules the existing background retry so
/// the snapshot can still land for later readers, while the wake falls back to
/// the raw output snapshot.
async fn capture_exit_conversation_for_wake(
    deps: &crate::run::RunDeps,
    computer: Id,
    row: &BackgroundProcessRow,
    stopped: bool,
) {
    if row.conversation_snapshot.is_some() || coding_agent_kind(row).is_none() {
        return;
    }
    let Some(turn) = fetch_conversation_turn(deps, computer, row, false).await else {
        schedule_conversation_capture(EventScope::from_deps(deps), computer, row.clone(), stopped);
        return;
    };
    if let Some(prepared) = prepare_captured_turn(deps, computer, row, stopped, turn).await {
        store_captured_conversation(deps, computer, row, prepared).await;
    }
}

/// Scrubs one captured turn and serializes its bounded snapshot.
///
/// The transient live fields are cleared, a person's stop is recorded as such
/// with no failure text, and the serialized result is held to the snapshot
/// budget. `None` is a fail-closed refusal.
pub fn captured_turn(
    turn: &neha::coding_conversation::CodingConversationTurn,
    scrubber: Option<&crate::run::redaction::Scrubbed>,
    launch_available: bool,
    stopped: bool,
) -> Option<(neha::coding_conversation::CodingConversationTurn, String)> {
    let scrubber = scrubber?;
    if !launch_available {
        return None;
    }
    if !stopped && turn.status == CodingTurnStatus::Running {
        return None;
    }
    let mut turn = scrub_turn(turn, scrubber);
    if stopped {
        turn.status = CodingTurnStatus::Stopped;
        turn.error = None;
    }
    clear_transient_live_fields(&mut turn);
    let turn = fit_turn(turn);
    let snapshot = snapshot_json(&turn)?;
    Some((turn, snapshot))
}

/// Reduces one captured turn to the snapshot a row records, or `None` when the
/// answer must stay withheld.
///
/// A missing launch rule or scrubber is a fail-closed refusal, never a partial
/// answer. Every human-readable field passes through the scrubber, the
/// transient running word is cleared, a person's stop is recorded as such with
/// no failure text, and the serialized result is held to the snapshot budget.
pub fn captured_snapshot(
    turn: &neha::coding_conversation::CodingConversationTurn,
    scrubber: Option<&crate::run::redaction::Scrubbed>,
    launch_available: bool,
    stopped: bool,
) -> Option<String> {
    captured_turn(turn, scrubber, launch_available, stopped).map(|(_, snapshot)| snapshot)
}

/// Starts one in-process manager's event consumer.
///
/// The manager belongs to a Computer this Space runs itself, so its events
/// have no channel to travel: this task is the channel. It ends when the
/// manager's hub is dropped (the Space is closing) or when the plane is gone.
pub fn spawn_in_process(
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
pub async fn run_computer_worker(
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
pub async fn apply_exit_off_queue(scope: EventScope, computer: Id, ended: SessionEnded) {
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
pub async fn handle(scope: &EventScope, computer: Id, event: PendingEvent) {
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
pub async fn on_ended(deps: &crate::run::RunDeps, computer: Id, ended: SessionEnded) {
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
        .processes()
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
    let ended_in_record = if row.status == BackgroundProcessStatus::Running {
        match record_background_exit(plane, computer, &session, ended.exit_code).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    event = "process.exit_write_failed",
                    computer = %computer,
                    error = %error,
                    "a background process's exit could not be recorded"
                );
                // Keep the session tracked as active so the next calibration
                // sweep asks the Computer about it and records the end it
                // missed. Dropping it here would leave a Running row no later
                // path reconciles.
                false
            }
        }
    } else {
        if row.exit_code.is_none() && ended.exit_code.is_some() {
            // A reconciled end tombstoned the row without its exit code. The
            // Computer's late notice still fills it in (the update COALESCEs
            // the original exit instant) so clients and details stop showing
            // an unknown code.
            match record_background_exit(plane, computer, &session, ended.exit_code).await {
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
        // The row was already ended, so a failed exit-code backfill keeps the
        // end; only the late exit code stays unknown.
        true
    };
    if !ended_in_record {
        return;
    }
    sessions.background_ended(computer, &session);
    let acting_user_id = row.acting_user_id;
    let user_stopped = sessions.peek_user_stopped(computer, &session);
    let stop_reason = if user_stopped && ended.stop_reason.is_none() {
        Some(USER_STOPPED_REASON)
    } else {
        ended.stop_reason.as_deref()
    };
    capture_exit_conversation_for_wake(
        deps,
        computer,
        &row,
        user_stopped || stop_reason == Some(USER_STOPPED_REASON),
    )
    .await;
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
    // If a foreground Run already collected this session's terminal exit and
    // drained both streams (or explicitly stopped it), skip appending a
    // redundant ProcessEvent wake unless a user-stop cause still needs to be
    // reported. Still settle any bound Board Tasks that were waiting on this
    // `notify_on_exit` process.
    let settled = if !user_stopped && sessions.is_exit_wake_consumed(computer, &session) {
        if row.notify_on_exit {
            let thread = row.thread_id.unwrap_or(row.origin_message_id);
            let _ = plane.host.settle_thread_tasks(row.chat_id, thread).await;
        }
        true
    } else if already_exited && !has_final_output(ended.snapshot.as_deref()) {
        match crate::run::process_wake::terminal_wake_recorded(plane, computer, &session).await {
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
    deps: &crate::run::RunDeps,
    computer: Id,
    fired: neha::computer::WatchFired,
) {
    let plane = &deps.plane;
    let session = fired.session;
    let row = match plane
        .store
        .processes()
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
    if let Some(bot) = crate::run::process_wake::enqueue(
        plane,
        computer,
        &session,
        crate::run::process_wake::WakeKind::WatchFired {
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
        .processes()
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
pub async fn flush_early_watch(plane: &PlaneHolder, computer: Id, session: &str) {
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
pub async fn flush_early_watch_if_recorded(plane: &PlaneHolder, computer: Id, session: &str) {
    if let Ok(Some(_)) = plane
        .store
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        flush_early_watch(plane, computer, session).await;
    }
}

/// Delivers one taken early watch and clears its spent generation.
async fn deliver_early_watch(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
    watch_id: u64,
    reason: neha::computer::WatchReason,
    snapshot: Option<String>,
) {
    let deps = plane
        .process_sessions()
        .event_scope()
        .and_then(|scope| scope.upgrade());
    if let Some(deps) = &deps
        && let Some(bot) = crate::run::process_wake::enqueue(
            plane,
            computer,
            session,
            crate::run::process_wake::WakeKind::WatchFired {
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
        .processes()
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
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        plane
            .links
            .notify_background_changed(computer, Some(row.acting_user_id));
    }
}

/// Wakes one Bot's queue after a wake record was appended.
fn wake_bot(deps: &crate::run::RunDeps, bot: Id) {
    deps.plane.runs.enqueue_deps(deps, bot);
}

/// Enqueues one terminal wake, when the process asked for one.
///
/// Returns whether the wake settled: recorded, already present, or
/// deliberately refused. A transient failure returns `false` so the caller
/// keeps a user-stop mark for a later notice to report.
#[allow(clippy::too_many_arguments)]
async fn wake_ended(
    deps: &crate::run::RunDeps,
    computer: Id,
    session: &str,
    exit_code: Option<i32>,
    signal: Option<&str>,
    stop_reason: Option<&str>,
    snapshot: Option<&str>,
    stage: EndStage,
) -> bool {
    let plane = &deps.plane;
    let outcome = crate::run::process_wake::enqueue(
        plane,
        computer,
        session,
        crate::run::process_wake::WakeKind::Ended {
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
    if matches!(outcome, WakeOutcome::Refused)
        && let Ok(Some(row)) = plane
            .store
            .processes()
            .background_process(computer, session.to_owned())
            .await
        && row.notify_on_exit
    {
        let thread = row.thread_id.unwrap_or(row.origin_message_id);
        let _ = plane.host.settle_thread_tasks(row.chat_id, thread).await;
    }
    outcome.settled()
}

/// Reconciles the Space's background sessions with a reconnect sync.
pub async fn on_sync(deps: &crate::run::RunDeps, computer: Id, synced: Vec<SyncedProcessSession>) {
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
            .processes()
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
                .processes()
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
                .processes()
                .mark_background_process_exited(
                    computer,
                    sync.session.clone(),
                    sync.exit_code,
                    now_millis(plane),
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
            capture_exit_conversation_for_wake(
                deps,
                computer,
                &current,
                user_stopped || stop_reason == USER_STOPPED_REASON,
            )
            .await;
            plane
                .links
                .notify_background_changed(computer, Some(acting_user_id));
            // A reconnect sync that records the end before the Computer's
            // exit notice arrived is a reconciled end: the mark stays for the
            // late confirmed exit notice to consume (and expires on its own if
            // none comes), and the late notice can append final output under
            // the ordinary wake id. If a foreground Run already collected this
            // session's terminal exit, skip the redundant wake while still
            // settling bound Board Tasks.
            if !user_stopped && sessions.is_exit_wake_consumed(computer, &sync.session) {
                if current.notify_on_exit {
                    let thread = current.thread_id.unwrap_or(current.origin_message_id);
                    let _ = plane
                        .host
                        .settle_thread_tasks(current.chat_id, thread)
                        .await;
                }
            } else {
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
        } else if row.status == BackgroundProcessStatus::Exited
            && row.conversation_snapshot.is_none()
            && coding_agent_kind(&row).is_some()
            && !sessions.is_launch_secrets_scrubbed(computer, &sync.session)
        {
            // Backfill a coding conversation snapshot missed during an earlier
            // transient disconnect or restart while the Computer still retains
            // the exited session in its output window.
            let user_stopped = sessions.peek_user_stopped(computer, &sync.session);
            schedule_conversation_capture(EventScope::from_deps(deps), computer, row, user_stopped);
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
pub async fn ended_elsewhere(
    deps: &crate::run::RunDeps,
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
        .processes()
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
    let clock = Arc::clone(plane.clock());
    tokio::spawn(async move {
        clock.sleep(grace).await;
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
pub async fn wake_unregistered_exit(
    deps: &crate::run::RunDeps,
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
        .processes()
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
            .processes()
            .mark_background_process_exited(computer, session.clone(), None, now_millis(plane))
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
    capture_exit_conversation_for_wake(deps, computer, &row, reason == USER_STOPPED_REASON).await;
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
pub async fn finish_reconciled_end(
    deps: &crate::run::RunDeps,
    computer: Id,
    session: String,
    reason: &str,
    token: u64,
) {
    let plane = &deps.plane;
    let sessions = plane.process_sessions();
    #[cfg(any(test, feature = "test-support"))]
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
        .processes()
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
        .processes()
        .mark_background_process_exited(computer, session.clone(), None, now_millis(plane))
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
    capture_exit_conversation_for_wake(deps, computer, &row, reason == USER_STOPPED_REASON).await;
    if !user_stopped && sessions.is_exit_wake_consumed(computer, &session) {
        if row.notify_on_exit {
            let thread = row.thread_id.unwrap_or(row.origin_message_id);
            let _ = plane.host.settle_thread_tasks(row.chat_id, thread).await;
        }
    } else {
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
    }
    // The reconciled transition and wake append are complete; release this
    // token only if it is still the latest schedule (a newer schedule began
    // during the append must keep its own token).
    sessions.cancel_reconcile(computer, &session, token);
}

/// Records that a foreground Run's `process_read` already observed a
/// background session's exit with both streams at end, suppressing a redundant
/// trailing `notify_on_exit` wake while still settling any bound Board Tasks.
pub async fn mark_foreground_exit_collected(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
    owner_key: Option<&str>,
    exit_code: Option<i32>,
) {
    let Some(owner_key) = owner_key else {
        return;
    };
    let sessions = plane.process_sessions();
    let _gate = sessions.terminal_gate(computer, session).await;
    match plane
        .store
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(Some(row)) if row.owner_key == owner_key => {
            sessions.mark_exit_wake_consumed(computer, session);
            let was_running = row.status == BackgroundProcessStatus::Running;
            if was_running {
                let _ = record_background_exit(plane, computer, session, exit_code).await;
                sessions.background_ended(computer, session);
                plane
                    .links
                    .notify_background_changed(computer, Some(row.acting_user_id));
                if row.notify_on_exit {
                    let thread = row.thread_id.unwrap_or(row.origin_message_id);
                    let _ = plane.host.settle_thread_tasks(row.chat_id, thread).await;
                }
            }
            if let Some(scope) = plane.process_sessions().event_scope() {
                let stopped = sessions.peek_user_stopped(computer, session);
                schedule_conversation_capture(scope, computer, row, stopped);
            }
        }
        Ok(Some(_)) | Ok(None) => {}
        Err(error) => log_failure("foreground_exit", error),
    }
}

/// Forgets a background session a successful stop already ended.
///
/// The stop's answer carried its final output, so the row and the sealed
/// launch rules have no further reader: keeping them would only leave a
/// tombstone a later restart could mistake for a resumable session.
pub async fn stop_background(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
    owner_key: Option<&str>,
) {
    let Some(owner_key) = owner_key else {
        return;
    };
    let sessions = plane.process_sessions();
    let _gate = sessions.terminal_gate(computer, session).await;
    match plane
        .store
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(Some(row)) if row.owner_key == owner_key => {
            sessions.mark_exit_wake_consumed(computer, session);
            let notify_was_running =
                row.status == BackgroundProcessStatus::Running && row.notify_on_exit;
            let _ = plane
                .store
                .processes()
                .delete_background_process(computer, row.session_id.clone())
                .await;
            delete_launch_secrets(plane.secrets.as_ref(), computer, &row.session_id).await;
            sessions.forget_background(computer, &row.session_id);
            sessions.clear_scrubbed_launch_secret(computer, &row.session_id);
            plane
                .links
                .notify_background_changed(computer, Some(row.acting_user_id));
            if notify_was_running {
                let thread = row.thread_id.unwrap_or(row.origin_message_id);
                let _ = plane.host.settle_thread_tasks(row.chat_id, thread).await;
            }
        }
        Ok(Some(_)) | Ok(None) => {}
        Err(error) => log_failure("stop", error),
    }
}

/// Ends one synced session the Space cannot attribute to a recorded owner.
fn stop_orphan(plane: &PlaneHolder, computer: Id, sync: &SyncedProcessSession) {
    // A Computer with no live channel cannot be told to stop anything: the
    // link is offline, so there is no peer to receive the scope notice.
    if plane.links.channel_version(computer).is_none() {
        return;
    }
    plane.links.stop_background_scope(
        computer,
        &sync.bot,
        Some(&sync.owner_key),
        Some(&sync.session),
    );
}

/// Rehydrates every running background process from the record at startup.
///
/// A row belongs to a process-local Hosted Computer only when this Space runs
/// Hosted sandboxes itself: those processes died with the previous Space
/// process, so their rows are tombstoned here instead of waiting for a
/// `ProcessSync` that can never come. A row on a channel Computer stays for the
/// reconnect's sync to reconcile.
pub async fn startup_reconcile(
    plane: &Arc<PlaneHolder>,
) -> Result<(), neha_record::store::StoreError> {
    let summaries = plane
        .store
        .processes()
        .background_processes_all_summaries()
        .await?;
    let local_hosted = plane.in_process_hosted;
    let sessions = plane.process_sessions();
    let now = now_millis(plane);
    let output_retention =
        i64::try_from(neha::computer::EXITED_BACKGROUND_RETENTION.as_millis()).unwrap_or(i64::MAX);
    for summary in summaries {
        let row = summary.row;
        if row.status == BackgroundProcessStatus::Exited {
            let inside_output_retention = row
                .exited_at
                .or(Some(row.updated_at))
                .is_some_and(|exited| exited.saturating_add(output_retention) > now);
            if inside_output_retention {
                // An exited tombstone inside the Computer's 30-minute output
                // buffer window still answers reads and wakes, so its launch
                // rules survive the restart. Beyond 30 minutes only SQL
                // metadata (and any durable coding conversation snapshot)
                // stays readable, and launch secrets are not kept in RAM or SQL.
                let launch =
                    load_launch_secrets(plane.secrets.as_ref(), row.computer_id, &row.session_id)
                        .await;
                sessions.hydrate_background(&row, launch);
            } else if delete_launch_secrets(
                plane.secrets.as_ref(),
                row.computer_id,
                &row.session_id,
            )
            .await
            {
                sessions.mark_launch_secrets_scrubbed(row.computer_id, &row.session_id);
            }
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
                .processes()
                .mark_background_process_exited(
                    row.computer_id,
                    row.session_id.clone(),
                    None,
                    now_millis(plane),
                )
                .await;
            delete_launch_secrets(plane.secrets.as_ref(), row.computer_id, &row.session_id).await;
            sessions.forget_background(row.computer_id, &row.session_id);
            continue;
        }
        let launch =
            load_launch_secrets(plane.secrets.as_ref(), row.computer_id, &row.session_id).await;
        sessions.hydrate_background(&row, launch);
    }
    Ok(())
}

/// The cleanup handles a command cascade needs.
///
/// Command handlers hold no `CommandPlane`, and a plane-backed wake is not
/// wanted from a cascade: the process is ending, so its Conversation learns
/// about it from the recorded end only when the process asked for a notice.
pub struct Cleanup<'a> {
    store: &'a dyn neha_record::store::RecordBackend,
    secrets: &'a dyn BotSecrets,
    links: &'a dyn BotLinksPort,
    sessions: Arc<ProcessSessions>,
    settler: Option<&'a dyn BoardTaskSettler>,
}

impl<'a> Cleanup<'a> {
    /// Builds the cleanup handles from the parts a command context owns.
    pub fn from_parts(
        store: &'a dyn neha_record::store::RecordBackend,
        secrets: &'a dyn BotSecrets,
        links: &'a dyn BotLinksPort,
        sessions: Arc<ProcessSessions>,
    ) -> Self {
        Self {
            store,
            secrets,
            links,
            sessions,
            settler: None,
        }
    }

    /// Attaches a Board Task settler so removing a `notify_on_exit` process
    /// re-evaluates any bound Board Task waiting on it.
    pub fn with_settler(mut self, settler: &'a dyn BoardTaskSettler) -> Self {
        self.settler = Some(settler);
        self
    }

    /// Ends every background process one Bot started.
    pub async fn bot(&self, bot: Id) {
        match self.store.background_processes_for_bot(bot).await {
            Ok(rows) => self.cascade(rows).await,
            Err(error) => log_failure("bot", error),
        }
    }

    /// Ends one Bot's background processes on one Computer only.
    pub async fn bot_on_computer(&self, bot: Id, computer: Id) {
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
    pub async fn computer(&self, computer: Id) {
        match self.store.background_processes_for_computer(computer).await {
            Ok(rows) => self.cascade(rows).await,
            Err(error) => log_failure("computer", error),
        }
    }

    /// Ends every background process of one Conversation.
    pub async fn chat(&self, chat: Id) {
        match self.store.background_processes_for_chat(chat).await {
            Ok(rows) => self.cascade(rows).await,
            Err(error) => log_failure("chat", error),
        }
    }

    /// Ends the background processes one acting User started in one
    /// Conversation.
    ///
    /// A Group removal or role revocation withdraws exactly one User's
    /// authority in exactly one Conversation, so another User's process in
    /// the same Group keeps running.
    pub async fn chat_acting(&self, chat: Id, acting: Id) {
        match self.store.background_processes_for_chat(chat).await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> = rows
                    .into_iter()
                    .filter(|row| row.acting_user_id == acting)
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
    pub async fn chat_bot(&self, chat: Id, bot: Id) {
        match self.store.background_processes_for_chat(chat).await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> =
                    rows.into_iter().filter(|row| row.bot_id == bot).collect();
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
    pub async fn chat_except(&self, chat: Id, keep: &HashSet<Id>) {
        match self.store.background_processes_for_chat(chat).await {
            Ok(rows) => {
                let rows: Vec<BackgroundProcessRow> = rows
                    .into_iter()
                    .filter(|row| !keep.contains(&row.acting_user_id))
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
    pub async fn acting_user(&self, acting: Id) {
        match self
            .store
            .background_processes_for_acting_user(acting)
            .await
        {
            Ok(rows) => self.cascade(rows).await,
            Err(error) => log_failure("user", error),
        }
    }

    /// Ends the listed background processes, then deletes their rows and
    /// sealed launch rules.
    ///
    /// One `ProcessStopScope` per `(Computer, Bot, owner)` reaches a connected
    /// Computer before any row disappears so it ends those sessions itself; an
    /// offline Computer has no channel and its rows are simply deleted here.
    /// The owner is part of the scope on
    /// purpose: a cascade for one Conversation, one departing Member, or one
    /// expired process must never stop another User's process on the same Bot
    /// and Computer. The deletion is what keeps a later hydration from
    /// resurrecting a process the Space no longer owns.
    pub async fn cascade(&self, rows: Vec<BackgroundProcessRow>) {
        if rows.is_empty() {
            return;
        }
        let mut scopes: BTreeMap<(Id, Id, String), ()> = BTreeMap::new();
        let mut settle_threads: HashSet<(Id, Id)> = HashSet::new();
        for row in &rows {
            scopes.insert((row.computer_id, row.bot_id, row.owner_key.clone()), ());
            if row.status == BackgroundProcessStatus::Running && row.notify_on_exit {
                settle_threads
                    .insert((row.chat_id, row.thread_id.unwrap_or(row.origin_message_id)));
            }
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
            self.sessions
                .clear_scrubbed_launch_secret(row.computer_id, &row.session_id);
            self.links
                .notify_background_changed(row.computer_id, Some(row.acting_user_id));
        }
        if let Some(settler) = self.settler {
            for (chat, thread) in settle_threads {
                let _ = settler.settle_thread_tasks(chat, thread).await;
            }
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
        // An offline Computer has no channel to receive the scope notice.
        if self.links.channel_version(computer).is_none() {
            return;
        }
        self.links
            .stop_background_scope(computer, &bot.to_string(), owner_key, session);
    }
}

/// Logs one cleanup failure without failing the command that already
/// committed.
fn log_failure(scope: &'static str, error: neha_record::store::StoreError) {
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
pub async fn reap_computer(deps: &crate::run::RunDeps, computer: Id, reason: &str) {
    let plane = &deps.plane;
    let rows = match plane
        .store
        .processes()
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

/// Sweeps expired Hosted lifetimes, expired output-buffer launch secrets, and
/// metadata-retention-expired tombstones.
///
/// The Computer enforces Hosted lifetime and the 30-minute output-buffer
/// retention locally even while disconnected; this Space-side sweep is the
/// belt to that brace. A row whose Space-side lifetime deadline passed is
/// stopped and forgotten, and a wake is sent once when the process asked for
/// one. An exited row drops its sealed launch secrets and in-memory session
/// handle once the Computer's 30-minute output window passes, while keeping
/// its SQL metadata row (working directory, command summary, session id)
/// copyable until the 7-day metadata retention expires.
pub async fn sweep(plane: Arc<PlaneHolder>) {
    // A Space that never installed Run dependencies (a unit test) still reaps
    // expired rows; it just cannot append the terminal wake.
    let deps = plane
        .process_sessions()
        .event_scope()
        .and_then(|scope| scope.upgrade());
    let summaries = match plane
        .store
        .processes()
        .background_processes_all_summaries()
        .await
    {
        Ok(summaries) => summaries,
        Err(error) => {
            log_failure("sweep", error);
            return;
        }
    };
    let sessions = plane.process_sessions();
    let now = now_millis(&plane);
    let output_retention =
        i64::try_from(neha::computer::EXITED_BACKGROUND_RETENTION.as_millis()).unwrap_or(i64::MAX);
    let metadata_retention =
        i64::try_from(neha::computer::EXITED_BACKGROUND_METADATA_RETENTION.as_millis())
            .unwrap_or(i64::MAX);
    let mut expired = Vec::new();
    let mut scrub_secrets = Vec::new();
    let mut reaped = Vec::new();
    for summary in summaries {
        let row = summary.row;
        match row.status {
            BackgroundProcessStatus::Running => {
                if row.expires_at.is_some_and(|deadline| deadline <= now) {
                    expired.push(row);
                }
            }
            BackgroundProcessStatus::Exited => {
                let exited = row.exited_at.or(Some(row.updated_at));
                // Exited rows that carry a scrubbed coding-conversation
                // snapshot follow their Conversation's lifetime (reclaimed by
                // Chat/Group/Board/Bot/Computer/User cascade deletes) instead
                // of being reaped after 7 days.
                if !summary.has_conversation_snapshot
                    && exited.is_some_and(|at| at.saturating_add(metadata_retention) <= now)
                {
                    reaped.push(row);
                } else if exited.is_some_and(|at| at.saturating_add(output_retention) <= now)
                    && !sessions.is_launch_secrets_scrubbed(row.computer_id, &row.session_id)
                {
                    scrub_secrets.push(row);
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
    if !scrub_secrets.is_empty() {
        for row in scrub_secrets {
            let deleted =
                delete_launch_secrets(plane.secrets.as_ref(), row.computer_id, &row.session_id)
                    .await;
            sessions.forget_background(row.computer_id, &row.session_id);
            if deleted {
                sessions.mark_launch_secrets_scrubbed(row.computer_id, &row.session_id);
            }
        }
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
    deps: Option<&crate::run::RunDeps>,
    plane: &PlaneHolder,
    rows: Vec<BackgroundProcessRow>,
    reason: Option<&str>,
) {
    if rows.is_empty() {
        return;
    }
    let cleanup = Cleanup {
        store: plane.store.backend(),
        secrets: plane.secrets.as_ref(),
        links: plane.links.as_ref(),
        sessions: plane.process_sessions(),
        settler: Some(&plane.host),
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
                .processes()
                .mark_background_process_exited(
                    row.computer_id,
                    row.session_id.clone(),
                    None,
                    now_millis(plane),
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
        let notify_was_running = running && row.notify_on_exit;
        if let Err(error) = plane
            .store
            .processes()
            .delete_background_process(row.computer_id, row.session_id.clone())
            .await
        {
            log_failure("row", error);
        }
        delete_launch_secrets(plane.secrets.as_ref(), row.computer_id, &row.session_id).await;
        plane
            .process_sessions()
            .forget_background(row.computer_id, &row.session_id);
        plane
            .process_sessions()
            .clear_scrubbed_launch_secret(row.computer_id, &row.session_id);
        plane
            .links
            .notify_background_changed(row.computer_id, Some(row.acting_user_id));
        if notify_was_running {
            let thread = row.thread_id.unwrap_or(row.origin_message_id);
            let _ = plane.host.settle_thread_tasks(row.chat_id, thread).await;
        }
    }
}

/// Corrects the stored watch state after one read or write armed or spent it.
///
/// The Computer echoes the generation it armed on the start/read/write answer;
/// the Space stores it so a late fired frame can only clear its own watch.
pub async fn record_watch_request(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
    watch_id: Option<u64>,
    watch: Option<u32>,
    max_secs: Option<u32>,
) {
    let idle = watch.filter(|secs| *secs > 0);
    let existing_max = if idle.is_some() && max_secs.is_none() {
        plane
            .store
            .processes()
            .background_process(computer, session.to_owned())
            .await
            .ok()
            .flatten()
            .and_then(|row| row.watch_max_secs)
    } else {
        None
    };
    let max = idle.map(|_| {
        max_secs
            .or(existing_max)
            .unwrap_or(neha::computer::DEFAULT_WATCH_MAX_SECS)
    });
    let watch_id = idle.and(watch_id);
    if let Err(error) = plane
        .store
        .processes()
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
        .processes()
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
pub async fn clear_auto_wakes(
    store: &dyn neha_record::store::RecordBackend,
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
pub async fn owner_rows(
    store: &dyn neha_record::store::RecordBackend,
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
pub fn listing_entry(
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
    use neha::coding_conversation::{CodingConversationTurn, CodingTurnStatus};
    use neha::id::Id;

    use crate::run::redaction::Scrubbed;

    use super::{captured_snapshot, clean_text, owner_key};

    /// Builds one captured turn whose text still carries a launch secret.
    fn captured_turn() -> CodingConversationTurn {
        CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: Some("fix the build with vault-secret-value".to_owned()),
            replies: vec!["I ran tests with vault-secret-value".to_owned()],
            live_replies_unavailable: true,
            status: CodingTurnStatus::Completed,
            error: None,
            truncated: false,
            ..CodingConversationTurn::default()
        }
    }

    #[test]
    fn a_capture_scrubs_its_text_and_never_stores_transient_or_legacy_live_fields() {
        let scrubber = Scrubbed::new(None, &["vault-secret-value".to_owned()]);
        let json = captured_snapshot(&captured_turn(), Some(&scrubber), true, false)
            .expect("a small turn fits the snapshot budget");
        assert!(!json.contains("vault-secret-value"), "{json}");
        assert!(json.contains("[redacted]"), "{json}");
        for field in [
            "live_replies_unavailable",
            "live_status",
            "activity_count",
            "unstructured_output",
            "last_activity_at",
        ] {
            assert!(!json.contains(field), "{field} must stay out of {json}");
        }
        let stored: CodingConversationTurn = serde_json::from_str(&json).unwrap();
        assert!(!stored.live_replies_unavailable);
        assert_eq!(stored.agent_session_id.as_deref(), Some("session-7"));
        assert_eq!(stored.status, CodingTurnStatus::Completed);
    }

    #[test]
    fn a_capture_without_launch_rules_or_a_scrubber_writes_nothing() {
        let scrubber = Scrubbed::empty();
        assert_eq!(
            captured_snapshot(&captured_turn(), None, true, false),
            None,
            "a scrubber that cannot be verified keeps the answer withheld"
        );
        assert_eq!(
            captured_snapshot(&captured_turn(), Some(&scrubber), false, false),
            None,
            "missing launch rules keep the answer withheld"
        );
    }

    #[test]
    fn a_stopped_capture_records_the_stop_and_drops_the_failure_text() {
        let scrubber = Scrubbed::empty();
        let mut turn = captured_turn();
        turn.status = CodingTurnStatus::Failed;
        turn.error = Some("killed by signal".to_owned());
        let json = captured_snapshot(&turn, Some(&scrubber), true, true)
            .expect("a small turn fits the snapshot budget");
        let stored: CodingConversationTurn = serde_json::from_str(&json).unwrap();
        assert_eq!(stored.status, CodingTurnStatus::Stopped);
        assert_eq!(
            stored.error, None,
            "a person's stop is not a failure reason"
        );
    }

    #[test]
    fn an_unstopped_running_capture_is_never_persisted_for_an_exited_row() {
        let scrubber = Scrubbed::empty();
        let mut turn = captured_turn();
        turn.status = CodingTurnStatus::Running;
        assert_eq!(
            captured_snapshot(&turn, Some(&scrubber), true, false),
            None,
            "an exited row must not store an in-flight running status"
        );
        // Manual stop converts an in-flight running capture to Stopped.
        let stopped = captured_snapshot(&turn, Some(&scrubber), true, true)
            .expect("manual stop normalizes running capture to Stopped");
        let stored: CodingConversationTurn = serde_json::from_str(&stopped).unwrap();
        assert_eq!(stored.status, CodingTurnStatus::Stopped);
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
}
