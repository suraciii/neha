//! The managed process sessions one Space process knows about.
//!
//! A session lives on a Computer, but the Space still holds three things about
//! it: which Computer a Run used, how many sessions keep that Computer active,
//! and the raw output tail it has not shown the Model yet. The tail is what
//! makes a secret split across two reads harmless: a byte is only answered
//! once enough following output arrived to scrub the whole match.
//!
//! A Run-bound session ends with its Run and is forgotten with it. A
//! background session outlives both: its durable metadata lives in
//! `background_processes` and its launch rules in a sealed named secret, so a
//! restarted Space can resume the stream after the Computer reports the
//! session's cursors in `DeviceFrame::ProcessSync`. The in-memory registry
//! stays a cache of what this process has seen, never the authority for
//! whether a background process still runs.

use std::collections::{BTreeSet, HashMap, VecDeque};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha_computer::{ProcessManager, ProcessReply, SyncedProcessSession};
use tokio::sync::broadcast;

use crate::commands::CommandPlane;

/// The command authority as the session event layer names it.
///
/// The event layer is Tier 3 and may not name Tier 5 directly. This alias
/// lives beside the one allowlisted dependency (`bot::process_sessions` ->
/// `commands`), so the consumer and cascade code can hold the authority while
/// the architecture checker still sees the edge only here.
pub(crate) type EventPlane = CommandPlane;
use crate::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

/// Which of one session's two streams a withheld tail belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Stream {
    /// The session's standard output, or its whole terminal stream.
    Stdout,
    /// The session's standard error; never used by a terminal session.
    Stderr,
}

/// Scrubs a prefix of one raw output window.
///
/// The scrubber answers the scrubbed text of as much of `raw` as it can prove
/// whole: a secret match that crosses the safe end stops the prefix before its
/// own first byte, so no read ever answers half a secret. The `budget` is the
/// room the answer has for its *scrubbed* text: a whole match is always
/// answered as its short marker, so a long secret never costs raw bytes of
/// answer, and the result never exceeds the budget.
pub(crate) trait PrefixScrubber {
    /// Returns the scrubbed prefix and how many raw bytes it covers.
    ///
    /// `limit` is the last raw byte that may be answered this time; `budget`
    /// is the bytes of scrubbed text the answer may contain. A match that
    /// crosses `limit` is answered in no part, and nothing is answered beyond
    /// what the budget holds.
    fn scrub_prefix(&self, raw: &str, limit: usize, budget: usize) -> (String, usize);

    /// Returns how many trailing raw bytes could still become a match.
    ///
    /// A managed session answers output while it is still being written, so
    /// the bytes that could start a secret must wait for its rest. Zero means
    /// no suffix of the raw output is a prefix of any value this scrubber
    /// matches.
    fn partial_suffix_len(&self, raw: &str) -> usize;

    /// Returns how many leading raw bytes immediately after a dropped range
    /// (`lost_bytes > 0`) could complete a secret whose prefix was evicted.
    fn leading_partial_len(&self, raw: &str) -> usize;

    /// Returns whether post-gap `raw` bytes could still grow into a proper
    /// suffix of an evicted secret (or a full match straddling one) and must
    /// wait for more bytes before clearing `after_gap`.
    fn needs_more_post_gap(&self, raw: &str) -> bool;

    /// Returns the first position at or after `from` that starts outside
    /// every match and on a character boundary.
    ///
    /// A window trimmed from its front must not cut a match in two: the part
    /// left behind would be answered as plain text.
    fn trim_point(&self, raw: &str, from: usize) -> usize;
}

/// How much raw output one session keeps before its withheld tail is answered.
pub(crate) const MAX_WITHHELD_BYTES: usize = 512 * 1024;

/// One session's un-answered output and the cursors on both sides.
#[derive(Default)]
struct Window {
    /// Raw output the Computer sent that the Model has not been answered.
    raw: String,
    /// The Computer's cursor for the next request.
    computer: u64,
    /// The raw-stream cursor the Model was last told.
    model: u64,
    /// Whether the next non-empty bytes follow a ring-eviction gap (`lost_bytes > 0`)
    /// and may therefore start with the trailing suffix of a cut secret.
    after_gap: bool,
    /// Bytes the Computer moved past a reconnect sync without this window
    /// seeing them. The next answer reports them as lost and skips the Model's
    /// cursor over them, so a lost read answer never turns into silent data
    /// loss or a cursor that no longer names a real byte.
    gap: u64,
}

/// The redaction rules one session started under.
///
/// The Set is resolved when the start is dispatched and kept for the whole
/// session: a Vault entry the User deletes or replaces afterwards, or a Bot
/// token reissued after a Run recovery, would otherwise stop being matched,
/// and the session could print the old value it still holds.
#[derive(Clone, Debug, Default)]
pub(crate) struct LaunchSecrets {
    /// The Bot token the start's command was given.
    pub(crate) token: Option<String>,
    /// The Vault values the start's command was given.
    pub(crate) values: Vec<String>,
}

/// What one session belongs to.
#[derive(Clone)]
struct Entry {
    computer: Id,
    bot: Id,
    /// The Run that started a Run-bound session; absent for a background one.
    run: Option<Id>,
    active: bool,
    /// The connection generation that started the session.
    ///
    /// A replaced connection's sessions are dropped by generation, not by
    /// Computer: a reconnect must not leave the old connection's count behind,
    /// and the old connection's late disconnect must not touch the new one.
    connection: Option<String>,
    /// The redaction rules the session started under.
    ///
    /// `None` is a background session whose sealed launch rules could not be
    /// read after a restart. Its output must then be withheld whole instead of
    /// answered unscrubbed.
    secrets: Option<Arc<LaunchSecrets>>,
    /// Whether this session outlives its Run.
    background: bool,
    /// The deterministic ownership key of a background session.
    owner_key: Option<String>,
    /// When the Space last saw output from this session, for listings.
    last_output: Instant,
}

/// A session that ended before its start answer registered it.
struct EarlyEnd {
    computer: Id,
    /// The Run that asked, or `None` for a background session.
    run: Option<Id>,
    session: String,
    connection: Option<String>,
}

/// How many too-early exit notices one Space process keeps.
///
/// A notice can only arrive before its START while both frames are in flight;
/// the bound keeps a Computer that invents session ids from growing memory.
const MAX_EARLY_ENDS: usize = 32;

/// A silence watch that fired before its start answer registered the row.
///
/// The Computer arms a start's watch before it replies, and a short enough
/// `watch_max_secs` can fire while the start answer is still in flight. The
/// notice must wait for the row, or the wake would be lost and the row would
/// stay armed forever.
struct EarlyWatch {
    computer: Id,
    session: String,
    watch_id: u64,
    reason: neha_computer::WatchReason,
    snapshot: Option<String>,
}

/// How many too-early watch notices one Space process keeps.
///
/// The same in-flight window as [`MAX_EARLY_ENDS`]; the bound keeps a
/// Computer that invents session ids from growing memory.
const MAX_EARLY_WATCHES: usize = 32;

/// How long a person's stop mark waits for its process's end before expiring.
///
/// A stop that succeeds always reaches an end path (an exit notice, a
/// reconnect sync, or the calibration sweep). The bound only keeps a mark
/// whose end could never be observed from making a much later natural exit
/// look like a user stop.
const USER_STOPPED_TTL: Duration = Duration::from_secs(10 * 60);

/// How many user-stop marks one Space process keeps.
///
/// A Computer that invents session ids must not grow this table without
/// bound; the oldest mark is dropped when a fresh one would exceed it.
const MAX_USER_STOPPED: usize = 1024;

/// Per-session terminal gates, keyed by Computer and session.
type TerminalGates = HashMap<(Id, String), Weak<tokio::sync::Mutex<()>>>;

/// One session's user-stop mark and the stop attempts that share it.
///
/// Several stops can target one running session at once. The first inserts
/// the mark and every attempt counts as pending until its stop request
/// settles; the mark leaves only when the last attempt failed without a
/// success, so a failure cannot roll back another attempt that stopped the
/// process.
#[derive(Clone, Copy)]
struct UserStop {
    marked: Instant,
    pending: usize,
    succeeded: bool,
    /// Whether a terminal wake that carried this user-stop cause was appended.
    ///
    /// A generic reconciled wake can exist before the stop mark is inserted;
    /// a later empty exit notice uses this flag to know whether the Bot has
    /// already been told the user stopped the process.
    reported: bool,
}

/// What one tracked Run holds in the session registry.
#[derive(Default)]
struct TrackedRun {
    /// The Bot that owns this Run, once a session registered it.
    bot: Option<Id>,
    /// Every Computer this Run started (or began starting) a session on.
    computers: BTreeSet<Id>,
}

/// The managed sessions one Space process knows about.
#[derive(Default)]
pub(crate) struct ProcessSessions {
    /// Sessions a Run started, by the Computer's own session id.
    sessions: Mutex<HashMap<String, Entry>>,
    /// Every Computer (and owning Bot) a Run started a session on.
    runs: Mutex<HashMap<Id, TrackedRun>>,
    /// The withheld output tail per session and stream.
    windows: Mutex<HashMap<(Id, String, Stream), Window>>,
    /// The managers of Computers this process runs itself.
    managers: Mutex<HashMap<Id, Arc<ProcessManager>>>,
    /// Exits whose start answer has not arrived yet.
    early_ends: Mutex<VecDeque<EarlyEnd>>,
    /// Watches that fired before their start answer wrote the row.
    early_watches: Mutex<VecDeque<EarlyWatch>>,
    /// Background sessions a person asked to stop from a client, by Computer
    /// and session id, with the instant the mark was taken and the attempts
    /// sharing it.
    ///
    /// The mark is taken before the Computer is told to stop, because an
    /// in-process Computer can report the end synchronously. A confirmed
    /// terminal path consumes it once its wake append settled so the wake can
    /// say the User stopped the process; a reconciled end leaves it for the
    /// Computer's late exit notice. A failed attempt shares that rollback with
    /// the other attempts for the same session.
    user_stopped: Mutex<HashMap<(Id, String), UserStop>>,
    /// The current connection generation of each Computer.
    generations: Mutex<HashMap<Id, String>>,
    /// The weak Run dependencies whose consumer owns in-process sessions.
    ///
    /// An in-process Computer has no channel reader, so its exits and watches
    /// reach nobody unless the Space subscribes to the manager directly. The
    /// scope upgrades only while the Space is alive, which keeps the registry
    /// from pinning the home lock through the dependencies that own it.
    event_scope: Mutex<Option<crate::bot::process_events::EventScope>>,
    /// The Computers whose in-process managers already deliver events.
    attached: Mutex<BTreeSet<Id>>,
    /// Per-session gates that serialize a terminal transition, its user-stop
    /// cause capture, and its terminal wake append. The cause is consumed only
    /// after that append settled, so racing exit paths build the same wake and
    /// the first append claims their shared deterministic id; the append stays
    /// under the gate so a reconciled and a late confirmed wake keep their
    /// transition order. Entries hold weak references and are pruned once
    /// dead.
    terminal_gates: Mutex<TerminalGates>,
    /// One latest reconciling-end token per `(Computer, session)`.
    ///
    /// A missing sync or calibration sweep issues a token for the deferred
    /// end it schedules. A running sync invalidates it before counting the
    /// session active again, and a finished or forgotten session drops it, so
    /// an obsolete deferred end can never tombstone a process that is still
    /// running.
    reconcile_tokens: Mutex<HashMap<(Id, String), u64>>,
    /// Source of fresh reconciling-end tokens; never reused after removal.
    next_reconcile_token: AtomicU64,
    /// A test override for the reconciling grace; `None` uses the production
    /// constant so one Space's deferred ends can wait less in wall-clock time
    /// without any global setting.
    reconcile_exit_grace: Mutex<Option<Duration>>,
    /// Test-only count of completed `finish_reconciled_end` calls and the
    /// notification that wakes a test waiting for the next one.
    #[cfg(test)]
    reconcile_finished: AtomicUsize,
    #[cfg(test)]
    reconcile_finished_notify: tokio::sync::Notify,
}

/// Counts one deferred end as finished when it leaves
/// `finish_reconciled_end`, on every return path.
#[cfg(test)]
pub(crate) struct ReconcileFinishGuard(Arc<ProcessSessions>);

#[cfg(test)]
impl Drop for ReconcileFinishGuard {
    fn drop(&mut self) {
        self.0.reconcile_finished.fetch_add(1, Ordering::SeqCst);
        self.0.reconcile_finished_notify.notify_waiters();
    }
}

impl ProcessSessions {
    /// Returns the session manager of a Computer this process runs itself.
    ///
    /// A Computer that runs in this process has no channel, so the Space owns
    /// its sessions directly and keeps the manager across the Run's actions.
    pub(crate) fn manager(&self, computer: Id) -> Arc<ProcessManager> {
        let (manager, created) = {
            let mut managers = self
                .managers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match managers.get(&computer) {
                Some(manager) => (Arc::clone(manager), false),
                None => {
                    // The session id names the Computer and a random
                    // generation, so two in-process Computers -- or two
                    // managers of one Computer -- never answer to the same id.
                    let generation = format!("{:032x}", rand::random::<u128>());
                    self.generations
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(computer, generation.clone());
                    let manager = Arc::new(ProcessManager::with_scope(format!(
                        "{computer}-{generation}"
                    )));
                    managers.insert(computer, Arc::clone(&manager));
                    (manager, true)
                }
            }
        };
        if created {
            self.attach_manager_events(computer, &manager);
        }
        manager
    }

    /// Returns the weak Run dependencies that own in-process session events.
    pub(crate) fn event_scope(&self) -> Option<crate::bot::process_events::EventScope> {
        self.event_scope
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Returns the manager a Computer already has, when it has one.
    pub(crate) fn manager_if_any(&self, computer: Id) -> Option<Arc<ProcessManager>> {
        self.managers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .cloned()
    }

    /// Reclaims the exited background sessions of every in-process manager.
    ///
    /// A Computer this Space runs itself has no daemon maintenance loop, so a
    /// finished session would otherwise keep its output ring and terminal
    /// parser for the life of the process. The periodic sweep calls this; a
    /// channel Computer's daemon reclaims its own.
    pub(crate) fn reclaim_in_process_background(&self) {
        let managers: Vec<Arc<ProcessManager>> = self
            .managers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        for manager in managers {
            let _ = manager.reclaim_expired_background();
        }
    }

    /// Delivers one in-process manager's events to the Space's consumer.
    ///
    /// An in-process Computer has no channel reader, so its exits and watches
    /// reach nobody unless the Space subscribes to the manager directly. The
    /// subscription is installed when the manager is created, or retroactively
    /// by [`Self::install_event_plane`] for a manager that began before the
    /// server published its command authority.
    fn attach_manager_events(&self, computer: Id, manager: &Arc<ProcessManager>) {
        let Some(scope) = self.event_scope() else {
            return;
        };
        if !self
            .attached
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(computer)
        {
            return;
        }
        // A manager may be created outside a Tokio runtime in a unit test. Its
        // events then stay in the manager's bounded offline queue, exactly as
        // they would while no channel is attached.
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let events = manager.attach_events();
        crate::bot::process_events::spawn_in_process(scope, computer, events);
    }

    /// Installs the weak Run dependencies that own in-process session events.
    ///
    /// The server calls this once, after it is fully built and before any Run
    /// can create an in-process manager. A manager created earlier (a test
    /// that installed the scope late) is attached here as well.
    pub(crate) fn install_event_scope(&self, scope: crate::bot::process_events::EventScope) {
        *self
            .event_scope
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(scope);
        let managers: Vec<(Id, Arc<ProcessManager>)> = self
            .managers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .map(|(computer, manager)| (*computer, Arc::clone(manager)))
            .collect();
        for (computer, manager) in managers {
            self.attach_manager_events(computer, &manager);
        }
    }

    /// Records that one Run started a session on one Computer.
    ///
    /// `active` is false when the Computer already reported the session's end
    /// before this answer named it: the notice was kept and the count starts
    /// corrected instead of permanently high.
    ///
    /// `connection` is the generation of the connection the start travelled
    /// on, for a Computer with a channel. Its sessions were dropped when a
    /// successor greeted, so an answer that arrives after that registers
    /// nothing and answers `false`. `None` is a Computer this Space runs
    /// itself, which has no connection to be replaced.
    pub(crate) fn opened(
        &self,
        computer: Id,
        bot: Id,
        run: Id,
        session: &str,
        secrets: Arc<LaunchSecrets>,
        connection: Option<&str>,
    ) -> bool {
        let registered = {
            // Both tables are locked together, in the order `run_ended` takes
            // them. An exit notice that overtakes this answer then either
            // finds the session here or leaves its record to be found now;
            // it can no longer fall between the two and leave the session
            // counted as work forever.
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut early = self
                .early_ends
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let current = self.generation(computer);
            if connection.is_some_and(|connection| current.as_deref() != Some(connection)) {
                return false;
            }
            let ended_early = early
                .iter()
                .position(|ended| ended.computer == computer && ended.session == session)
                .is_some_and(|index| {
                    early.remove(index);
                    true
                });
            sessions.insert(
                session.to_owned(),
                Entry {
                    computer,
                    bot,
                    run: Some(run),
                    active: !ended_early,
                    connection: current,
                    secrets: Some(secrets),
                    background: false,
                    owner_key: None,
                    last_output: Instant::now(),
                },
            );
            true
        };
        {
            let mut runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
            let tracked = runs.entry(run).or_default();
            tracked.bot = Some(bot);
            tracked.computers.insert(computer);
        }
        registered
    }

    /// Records that one background session started under one owner key.
    ///
    /// A background session has no Run to end it, and no connection that
    /// replaces it: a reconnect keeps it, and only an exit notice, a
    /// `ProcessSync` that omits it, or a cascade forgets it.
    /// Keeps one fired watch until its start answer writes the row.
    pub(crate) fn note_early_watch(
        &self,
        computer: Id,
        session: &str,
        watch_id: u64,
        reason: neha_computer::WatchReason,
        snapshot: Option<&str>,
    ) {
        let mut early = self
            .early_watches
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if early.len() >= MAX_EARLY_WATCHES {
            early.pop_front();
        }
        early.push_back(EarlyWatch {
            computer,
            session: session.to_owned(),
            watch_id,
            reason,
            snapshot: snapshot.map(ToOwned::to_owned),
        });
    }

    /// Takes the fired watch that overtook this session's start answer.
    pub(crate) fn take_early_watch(
        &self,
        computer: Id,
        session: &str,
    ) -> Option<(u64, neha_computer::WatchReason, Option<String>)> {
        let mut early = self
            .early_watches
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let index = early
            .iter()
            .position(|watch| watch.computer == computer && watch.session == session)?;
        let watch = early.remove(index)?;
        Some((watch.watch_id, watch.reason, watch.snapshot))
    }

    pub(crate) fn opened_background(
        &self,
        computer: Id,
        bot: Id,
        owner_key: &str,
        session: &str,
        secrets: Option<Arc<LaunchSecrets>>,
    ) -> bool {
        let ended_early = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut early = self
                .early_ends
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ended_early = early
                .iter()
                .position(|ended| {
                    ended.computer == computer && ended.session == session && ended.run.is_none()
                })
                .is_some_and(|index| {
                    early.remove(index);
                    true
                });
            sessions.insert(
                session.to_owned(),
                Entry {
                    computer,
                    bot,
                    run: None,
                    active: !ended_early,
                    connection: None,
                    secrets,
                    background: true,
                    owner_key: Some(owner_key.to_owned()),
                    last_output: Instant::now(),
                },
            );
            ended_early
        };
        !ended_early
    }

    /// Restores one background session from its durable row after a restart.
    pub(crate) fn hydrate_background(
        &self,
        row: &BackgroundProcessRow,
        secrets: Option<Arc<LaunchSecrets>>,
    ) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        sessions.insert(
            row.session_id.clone(),
            Entry {
                computer: row.computer_id,
                bot: row.bot_id,
                run: None,
                active: row.status == BackgroundProcessStatus::Running,
                connection: None,
                secrets,
                background: true,
                owner_key: Some(row.owner_key.clone()),
                last_output: Instant::now(),
            },
        );
    }

    /// Records that one Run is about to start a session on one Computer.
    ///
    /// The Run is registered before its `ProcessStart` leaves, so a start
    /// whose answer never arrives still leaves the Computer named at the Run's
    /// end. The notice then ends every session the Computer holds for that
    /// `(bot, run)`, even one the Space never learned a session id for.
    pub(crate) fn opening(&self, computer: Id, bot: Id, run: Id) {
        let mut runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
        let entry = runs.entry(run).or_default();
        entry.bot.get_or_insert(bot);
        entry.computers.insert(computer);
    }

    /// Returns the redaction rules one session started under.
    ///
    /// `None` means this Space cannot name them, as after a restart or for a
    /// session started by an older build; an answer that cannot be scrubbed
    /// with them must be withheld rather than shown.
    pub(crate) fn launch_secrets(&self, computer: Id, session: &str) -> Option<Arc<LaunchSecrets>> {
        self.sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(session)
            .filter(|entry| entry.computer == computer)
            .and_then(|entry| entry.secrets.as_ref().map(Arc::clone))
    }

    /// Records that one session's process ended, keeping its read window.
    ///
    /// A notice that arrives before the start answer is kept until `opened`
    /// names the session, so the count cannot stay high for a session that was
    /// never active here.
    ///
    /// `connection` is the generation of the connection that reported the end.
    /// A report from a replaced connection is stale and ignored: its sessions
    /// were dropped when its successor greeted, and its ids cannot name the
    /// successor's. `None` is an answer this Space's own request path read.
    pub(crate) fn ended(&self, computer: Id, run: Id, session: &str, connection: Option<&str>) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut early = self
            .early_ends
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let current = self.generation(computer);
        if connection.is_some_and(|connection| current.as_deref() != Some(connection)) {
            return;
        }
        if let Some(entry) = sessions.get_mut(session)
            && entry.computer == computer
        {
            // A background session is never named by a Run-bound notice; if
            // an id were reused, the durable record still owns its state.
            if !entry.background {
                entry.active = false;
                return;
            }
        }
        if early.iter().any(|ended| {
            ended.computer == computer && ended.session == session && ended.run == Some(run)
        }) {
            return;
        }
        if early.len() >= MAX_EARLY_ENDS {
            early.pop_front();
        }
        early.push_back(EarlyEnd {
            computer,
            run: Some(run),
            session: session.to_owned(),
            connection: current,
        });
    }

    /// Records that one background session's process ended.
    ///
    /// The entry stays: its read window holds the final output the wake and a
    /// later `process_read` still need. Only a cascade or a retention sweep
    /// forgets it.
    pub(crate) fn background_ended(&self, computer: Id, session: &str) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(entry) = sessions.get_mut(session)
            && entry.computer == computer
            && entry.background
        {
            entry.active = false;
            return;
        }
        // An exit can overtake its start answer. The registration then starts
        // the session inactive instead of counting work nobody runs.
        let mut early = self
            .early_ends
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if early
            .iter()
            .any(|ended| ended.computer == computer && ended.session == session)
        {
            return;
        }
        if early.len() >= MAX_EARLY_ENDS {
            early.pop_front();
        }
        early.push_back(EarlyEnd {
            computer,
            run: None,
            session: session.to_owned(),
            connection: None,
        });
    }

    /// Begins one stop attempt on a background session.
    ///
    /// A concurrent attempt shares the existing mark. Every attempt must call
    /// [`Self::finish_user_stop`] with its outcome; the mark survives while
    /// any attempt is pending or has succeeded.
    pub(crate) fn mark_user_stopped(&self, computer: Id, session: &str) {
        let mut stopped = self
            .user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        stopped.retain(|_, entry| now.saturating_duration_since(entry.marked) < USER_STOPPED_TTL);
        let key = (computer, session.to_owned());
        if let Some(entry) = stopped.get_mut(&key) {
            entry.pending = entry.pending.saturating_add(1);
            entry.marked = now;
            return;
        }
        if stopped.len() >= MAX_USER_STOPPED {
            let oldest = stopped
                .iter()
                .min_by_key(|(_, entry)| entry.marked)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                stopped.remove(&oldest);
            }
        }
        stopped.insert(
            key,
            UserStop {
                marked: now,
                pending: 1,
                succeeded: false,
                reported: false,
            },
        );
    }

    /// Settles one stop attempt, keeping the mark until no failed-only
    /// attempts remain.
    pub(crate) fn finish_user_stop(&self, computer: Id, session: &str, succeeded: bool) {
        let mut stopped = self
            .user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let key = (computer, session.to_owned());
        let Some(entry) = stopped.get_mut(&key) else {
            return;
        };
        entry.pending = entry.pending.saturating_sub(1);
        if succeeded {
            entry.succeeded = true;
        }
        if entry.pending == 0 && !entry.succeeded {
            stopped.remove(&key);
        }
    }

    /// Whether a background session currently carries a user-stop mark.
    ///
    /// A reconciled end checks this without consuming it: a later confirmed
    /// exit still needs the mark to report the same reason, and the mark
    /// expires on its own when no exit notice ever arrives.
    pub(crate) fn peek_user_stopped(&self, computer: Id, session: &str) -> bool {
        let mut stopped = self
            .user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        stopped.retain(|_, entry| now.saturating_duration_since(entry.marked) < USER_STOPPED_TTL);
        stopped.contains_key(&(computer, session.to_owned()))
    }

    /// Marks that a terminal wake carrying this user-stop cause was recorded.
    ///
    /// Only an existing live mark is updated; a mark already consumed or
    /// expired stays absent.
    pub(crate) fn note_user_stop_reported(&self, computer: Id, session: &str) {
        let mut stopped = self
            .user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        stopped.retain(|_, entry| now.saturating_duration_since(entry.marked) < USER_STOPPED_TTL);
        if let Some(entry) = stopped.get_mut(&(computer, session.to_owned())) {
            entry.reported = true;
        }
    }

    /// Whether a live user-stop mark has already had its cause reported in a
    /// terminal wake. An absent or expired mark is false.
    pub(crate) fn user_stop_reported(&self, computer: Id, session: &str) -> bool {
        let mut stopped = self
            .user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        stopped.retain(|_, entry| now.saturating_duration_since(entry.marked) < USER_STOPPED_TTL);
        stopped
            .get(&(computer, session.to_owned()))
            .is_some_and(|entry| entry.reported)
    }

    /// Serializes one session's terminal transition, cause capture, and
    /// terminal wake append. The user-stop mark is consumed only after that
    /// append settled; the append itself stays under the gate so a reconciled
    /// and a late confirmed wake keep their transition order. Callers hold the
    /// gate only for this per-session store/scrubber/append sequence, and wake
    /// enqueue never takes another terminal gate.
    pub(crate) async fn terminal_gate(
        &self,
        computer: Id,
        session: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let key = (computer, session.to_owned());
        let gate = {
            let mut gates = self
                .terminal_gates
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if gates.len() > 256 {
                gates.retain(|_, weak| weak.strong_count() > 0);
            }
            match gates.get(&key).and_then(Weak::upgrade) {
                Some(gate) => gate,
                None => {
                    let gate = Arc::new(tokio::sync::Mutex::const_new(()));
                    gates.insert(key, Arc::downgrade(&gate));
                    gate
                }
            }
        };
        gate.lock_owned().await
    }

    /// Consumes the user-stop mark of one background session, when present.
    pub(crate) fn take_user_stopped(&self, computer: Id, session: &str) -> bool {
        let mut stopped = self
            .user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        stopped.retain(|_, entry| now.saturating_duration_since(entry.marked) < USER_STOPPED_TTL);
        stopped.remove(&(computer, session.to_owned())).is_some()
    }

    /// Forgets one stopped session entirely.
    pub(crate) fn finished(&self, computer: Id, session: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(session);
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.remove(&(computer, session.to_owned(), Stream::Stdout));
        windows.remove(&(computer, session.to_owned(), Stream::Stderr));
    }

    /// Forgets one background session and its read window.
    ///
    /// A cascade calls this after it told the Computer to end the session: the
    /// durable row and its sealed launch rules are deleted by the same
    /// cascade, so nothing could resume the session here anyway.
    pub(crate) fn forget_background(&self, computer: Id, session: &str) {
        self.finished(computer, session);
        self.user_stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&(computer, session.to_owned()));
        self.reconcile_tokens
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&(computer, session.to_owned()));
        self.early_ends
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|ended| !(ended.computer == computer && ended.session == session));
    }

    /// Returns the Runs that still hold a session record, along with their
    /// owning Bot when known.
    pub(crate) fn known_runs(&self) -> Vec<(Id, Option<Id>)> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
        runs.iter()
            .map(|(&run, tracked)| {
                let bot = tracked.bot.or_else(|| {
                    sessions
                        .values()
                        .find(|entry| entry.run == Some(run))
                        .map(|entry| entry.bot)
                });
                (run, bot)
            })
            .collect()
    }

    /// Returns the connection generation currently greeting for a Computer.
    fn generation(&self, computer: Id) -> Option<String> {
        self.generations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .cloned()
    }

    /// Whether one connection generation still owns this Computer's events.
    ///
    /// A handler that outlived its connection must not apply a queued event
    /// over the state its successor already refreshed.
    pub(crate) fn is_current_generation(&self, computer: Id, generation: &str) -> bool {
        self.generation(computer).as_deref() == Some(generation)
    }

    /// Records the connection generation a Computer just greeted with.
    ///
    /// A new connection replaces the old one, so everything the old
    /// generation left behind is dropped here: its sessions, their windows,
    /// and any exit notices that named their sessions. This does not depend on
    /// whether the Space's link registration reports the replacement, because
    /// a stale count is the one thing a reconnect must never inherit.
    pub(crate) fn connected(&self, computer: Id, generation: String) {
        let previous = self
            .generations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(computer, generation.clone());
        if previous.as_deref() == Some(generation.as_str()) {
            return;
        }
        self.prune(computer, |stored| {
            stored.as_deref() != Some(generation.as_str())
        });
    }

    /// Forgets everything one connection generation of a Computer owned.
    ///
    /// The generation, not the Computer, is the key: an old connection that
    /// ends after its replacement must not clear the new connection's
    /// sessions, and a replaced connection's own records are already gone.
    pub(crate) fn disconnected(&self, computer: Id, generation: &str) {
        self.prune(computer, |stored| stored.as_deref() == Some(generation));
        let mut generations = self
            .generations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if generations.get(&computer).map(String::as_str) == Some(generation) {
            generations.remove(&computer);
        }
    }

    /// Drops the sessions of one Computer that match a stored-generation test.
    fn prune(&self, computer: Id, stale: impl Fn(&Option<String>) -> bool) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let removed: Vec<String> = sessions
            .iter()
            // A background session belongs to its owner key, not to the
            // connection that happened to start it: a replaced connection
            // leaves it running on the Computer and `ProcessSync` reconciles
            // it under the new one.
            .filter(|(_, entry)| {
                !entry.background && entry.computer == computer && stale(&entry.connection)
            })
            .map(|(session, _)| session.clone())
            .collect();
        for session in &removed {
            sessions.remove(session);
        }
        drop(sessions);
        if removed.is_empty() {
            return;
        }
        self.early_ends
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|ended| {
                if ended.computer != computer {
                    return true;
                }
                if removed.contains(&ended.session) {
                    return false;
                }
                // A background exit notice waits for its own start answer; a
                // replaced Run-bound connection's does not.
                ended.run.is_none() || !stale(&ended.connection)
            });
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.retain(|(owner, session, _), _| *owner != computer || !removed.contains(session));
    }

    /// Returns every session still counted as active work, by owner.
    ///
    /// The calibration sweep asks each named Computer for its own list and
    /// corrects the count of the sessions that are really gone.
    pub(crate) fn active_sessions(&self) -> Vec<(Id, Id, Id, String)> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        sessions
            .iter()
            .filter(|(_, entry)| entry.active && !entry.background)
            .filter_map(|(session, entry)| {
                entry
                    .run
                    .map(|run| (entry.computer, entry.bot, run, session.clone()))
            })
            .collect()
    }

    /// Returns every background session still counted as active work.
    pub(crate) fn active_background_sessions(&self) -> Vec<(Id, Id, String, String)> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        sessions
            .iter()
            .filter(|(_, entry)| entry.active && entry.background)
            .filter_map(|(session, entry)| {
                entry
                    .owner_key
                    .as_ref()
                    .map(|owner| (entry.computer, entry.bot, owner.clone(), session.clone()))
            })
            .collect()
    }

    /// Corrects the sessions one Computer answers for.
    ///
    /// Only the sessions in `checked` — the ones counted when the Computer was
    /// asked — are judged: a session started while the answer was in flight
    /// was not part of the question. A checked session the Computer no longer
    /// runs ended without its notice reaching this Space. A Computer keeps a
    /// session it no longer runs so that its output can still be read, so a
    /// listing counts only the entries that are not `exited`.
    pub(crate) fn reconcile(
        &self,
        computer: Id,
        run: Id,
        checked: &[String],
        listed: &[neha_computer::local::ProcessInfo],
    ) -> usize {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut corrected = 0;
        for session in checked {
            let Some(entry) = sessions.get_mut(session) else {
                continue;
            };
            if entry.computer != computer || entry.run != Some(run) || !entry.active {
                continue;
            }
            if !listed
                .iter()
                .any(|info| !info.exited && info.session == *session)
            {
                entry.active = false;
                corrected += 1;
            }
        }
        corrected
    }

    /// Returns how many sessions keep one Computer active.
    pub(crate) fn active(&self, computer: Id) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|entry| entry.computer == computer && entry.active)
            .count()
    }

    /// Whether one background session is currently counted as active work.
    pub(crate) fn is_active_background(&self, computer: Id, session: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(session)
            .is_some_and(|entry| entry.computer == computer && entry.background && entry.active)
    }

    /// Issues a token for one pending reconciling end of a session.
    ///
    /// Scheduling another reconciling end for the same session replaces the
    /// earlier token; the earlier deferred task then finds its token stale.
    pub(crate) fn begin_reconcile(&self, computer: Id, session: &str) -> u64 {
        let token = self
            .next_reconcile_token
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        self.reconcile_tokens
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert((computer, session.to_owned()), token);
        token
    }

    /// Invalidates any pending reconciling end for one session.
    pub(crate) fn invalidate_reconcile(&self, computer: Id, session: &str) {
        self.reconcile_tokens
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&(computer, session.to_owned()));
    }

    /// Whether one issued reconciling-end token is still the latest.
    pub(crate) fn reconcile_current(&self, computer: Id, session: &str, token: u64) -> bool {
        self.reconcile_tokens
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&(computer, session.to_owned()))
            .is_some_and(|current| *current == token)
    }

    /// Drops one reconciling-end token only while it is still the latest.
    pub(crate) fn cancel_reconcile(&self, computer: Id, session: &str, token: u64) {
        let mut tokens = self
            .reconcile_tokens
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let key = (computer, session.to_owned());
        if tokens.get(&key) == Some(&token) {
            tokens.remove(&key);
        }
    }

    /// How long a reconciling end waits for the Computer's own exit notice.
    pub(crate) fn reconcile_exit_grace(&self) -> Duration {
        self.reconcile_exit_grace
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .unwrap_or(crate::bot::process_events::RECONCILE_EXIT_GRACE)
    }

    /// Shortens or lengthens this Space's reconciling grace in tests.
    #[cfg(test)]
    pub(crate) fn set_reconcile_exit_grace(&self, grace: Duration) {
        *self
            .reconcile_exit_grace
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(grace);
    }

    /// Counts one deferred end as running once the guard drops.
    #[cfg(test)]
    pub(crate) fn reconcile_finish_guard(self: &Arc<Self>) -> ReconcileFinishGuard {
        ReconcileFinishGuard(Arc::clone(self))
    }

    /// How many deferred end calls have finished in this Space.
    #[cfg(test)]
    pub(crate) fn reconcile_finished_count(&self) -> usize {
        self.reconcile_finished.load(Ordering::SeqCst)
    }

    /// Waits until at least `count` deferred end calls have finished.
    #[cfg(test)]
    pub(crate) async fn wait_for_reconcile_finished(&self, count: usize) {
        loop {
            let notified = self.reconcile_finished_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.reconcile_finished.load(Ordering::SeqCst) >= count {
                return;
            }
            notified.await;
        }
    }

    /// Returns the Computer cursors one session's next stop must name.
    ///
    /// The Model never sees the Computer's cursors: the withheld tail is the
    /// Space's own. A stop still asks the Computer for output from where the
    /// Space stopped reading, so the last bytes reach the Model.
    pub(crate) fn cursors(&self, computer: Id, session: &str) -> (u64, u64) {
        let windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let stdout = windows
            .get(&(computer, session.to_owned(), Stream::Stdout))
            .map_or(0, |window| window.computer);
        let stderr = windows
            .get(&(computer, session.to_owned(), Stream::Stderr))
            .map_or(0, |window| window.computer);
        (stdout, stderr)
    }

    /// Answers one Computer reply through the withheld tail.
    ///
    /// The reply's chunks become the scrubbed output the Model reads. Every
    /// stream must continue from the cursor the Model was last told: a Model
    /// that names another cursor, as one from before a Space restart does, is
    /// refused instead of answered with unrelated bytes.
    ///
    /// Both streams are validated before either window changes, so a stale
    /// stderr cursor cannot leave stdout already advanced. The answer as a
    /// whole is bounded like the Computer's own: one read never returns more
    /// than its increment, and the rest waits for the next read.
    pub(crate) fn windowed(
        &self,
        computer: Id,
        expected: Option<(u64, u64)>,
        reply: ProcessReply,
        scrubber: &dyn PrefixScrubber,
    ) -> Result<ProcessReply, String> {
        // A rendered screen answers no stream output and moves no cursor: its
        // text is scrubbed as a whole by the caller, and a Model with no
        // memory of a restart can ask for it without knowing a byte offset.
        if reply.screen.is_some() {
            return Ok(reply);
        }
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut reply = reply;
        let keys = [
            (
                Stream::Stdout,
                (computer, reply.session.clone(), Stream::Stdout),
            ),
            (
                Stream::Stderr,
                (computer, reply.session.clone(), Stream::Stderr),
            ),
        ];
        // Validate every stream against the window it continues before any
        // window is changed. A rejected answer must leave both as they were.
        // A window re-aligned from a reconnect starts at the Computer's cursor
        // with no withheld bytes. A Model that asks from an earlier cursor (a
        // wake Run whose context predates the restart) is answered with those
        // bytes counted as lost instead of an error it could never satisfy.
        let mut model_gaps = [0_u64; 2];
        for (index, (stream, key)) in keys.iter().enumerate() {
            let (chunk, window) = match stream {
                Stream::Stdout => (&reply.stdout, windows.get(key)),
                Stream::Stderr => (&reply.stderr, windows.get(key)),
            };
            let computer_cursor = window.map_or(0, |window| window.computer);
            if chunk.cursor != computer_cursor {
                return Err(format!(
                    "this session's Computer cursor is out of date: the Computer answered from byte {} but the Space stopped at byte {computer_cursor}",
                    chunk.cursor
                ));
            }
            if let Some((stdout, stderr)) = expected {
                let model_cursor = window.map_or(0, |window| window.model);
                let asked = if *stream == Stream::Stdout {
                    stdout
                } else {
                    stderr
                };
                if asked != model_cursor {
                    if asked < model_cursor && window.is_some_and(|window| window.after_gap) {
                        model_gaps[index] = model_cursor - asked;
                    } else {
                        return Err(format!(
                            "this session's read cursor is out of date: the Model asked for byte {asked} but the Space is at byte {model_cursor}. Read the session again from its start"
                        ));
                    }
                }
            }
        }
        // Commit both streams. The answer's byte budget is shared: stdout is
        // read first, exactly as the Computer orders its own increments.
        let mut budget = neha_computer::local::MAX_PROCESS_READ_BYTES;
        for (index, (stream, key)) in keys.iter().enumerate() {
            let chunk = match stream {
                Stream::Stdout => &mut reply.stdout,
                Stream::Stderr => &mut reply.stderr,
            };
            let window = windows.entry(key.clone()).or_default();
            let pending_gap = window.gap;
            window.gap = 0;
            if chunk.lost_bytes > 0 {
                // The Computer dropped bytes nobody read. A match could have
                // crossed the gap, so the withheld tail can never be answered:
                // it is dropped with the gap and both count as lost output.
                let dropped = window.raw.len() as u64;
                window.raw.clear();
                window.model += chunk.lost_bytes + dropped;
                chunk.lost_bytes += dropped;
                window.after_gap = true;
            }
            window.computer = chunk.next_cursor;
            window.raw.push_str(&chunk.text);
            let mut waiting_post_gap = false;
            if window.after_gap {
                // The bytes immediately following an eviction gap may be the
                // trailing suffix (or a short leading slice of that suffix) of
                // a secret whose start was dropped. Hold output only while the
                // buffer could still grow into a proper suffix (or a full match
                // straddling it), so short ordinary output after a gap answers
                // immediately while split or overlapping secret tails never leak.
                let needs_more = !chunk.at_end && scrubber.needs_more_post_gap(&window.raw);
                if needs_more && window.raw.len() < MAX_WITHHELD_BYTES {
                    waiting_post_gap = true;
                } else {
                    let mut trimmed = false;
                    // Repeat stripping if a cut severed the start of an
                    // overlapping secret (e.g. `s...s` concatenated with itself).
                    while !window.raw.is_empty() {
                        let leading = scrubber.leading_partial_len(&window.raw);
                        if leading == 0 {
                            break;
                        }
                        let cut = scrubber.trim_point(&window.raw, leading);
                        if cut == 0 {
                            break;
                        }
                        window.raw.drain(..cut);
                        window.model += cut as u64;
                        chunk.lost_bytes += cut as u64;
                        trimmed = true;
                    }
                    // If `MAX_WITHHELD_BYTES` forced a trim while a trailing
                    // partial match still straddled the cut, keep `after_gap`
                    // armed for the next chunk.
                    window.after_gap = needs_more && trimmed;
                }
            }
            if window.raw.len() > MAX_WITHHELD_BYTES {
                // A session whose reader stops asking must not grow the
                // Space's memory without bound: keep the newest tail. The cut
                // is lost output the Model hears about, and it lands before a
                // whole match, never inside one.
                let cut = scrubber.trim_point(&window.raw, window.raw.len() - MAX_WITHHELD_BYTES);
                window.raw.drain(..cut);
                window.model += cut as u64;
                chunk.lost_bytes += cut as u64;
            }
            // Bytes the realigned window never held are lost output from the
            // Model's earlier cursor, reported without moving the window past
            // the answer it is about to give.
            chunk.lost_bytes += model_gaps[index];
            // A stream withholds only the suffix that could still grow into a
            // match; a short prompt is answered at once. Only the Computer's
            // end marker proves no more output can arrive: an ended process
            // may still have pages unread, and flushing those early would let
            // a secret escape in halves.
            let safe = if waiting_post_gap {
                0
            } else {
                let withheld = if chunk.at_end {
                    0
                } else {
                    scrubber.partial_suffix_len(&window.raw)
                };
                floor_char_boundary(&window.raw, window.raw.len().saturating_sub(withheld))
            };
            let (text, covered) = scrubber.scrub_prefix(&window.raw, safe, budget);
            debug_assert!(
                covered > 0
                    || window.raw.is_empty()
                    || safe == 0
                    || safe < window.raw.len()
                    || budget < crate::vault::REDACTED.len(),
                "a read with room for a marker must answer something or wait for a secret's rest"
            );
            window.raw.drain(..covered);
            let start = window.model;
            window.model += covered as u64;
            if pending_gap > 0 {
                // The window already skipped the gap when the reconnect moved
                // it to the Computer's boundary; the next answer reports it so
                // the loss is visible instead of silent.
                chunk.lost_bytes += pending_gap;
            }
            budget = budget.saturating_sub(text.len());
            // The end marker belongs to the Space's own retention: the
            // Computer may be done, but a tail the budget left behind is not
            // the end of what the Model can still read.
            chunk.at_end = chunk.at_end && window.raw.is_empty();
            chunk.cursor = start;
            chunk.next_cursor = window.model;
            chunk.text = text;
        }
        Ok(reply)
    }

    /// Returns the model-side cursors one session's next read must name.
    ///
    /// The Model never sees the Computer's cursors: the withheld tail is the
    /// Space's own. A listing answers these so a Model that starts a fresh Run
    /// after a Space restart can resume the stream it was already shown.
    pub(crate) fn model_cursors(&self, computer: Id, session: &str) -> (u64, u64) {
        let windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let stdout = windows
            .get(&(computer, session.to_owned(), Stream::Stdout))
            .map_or(0, |window| window.model);
        let stderr = windows
            .get(&(computer, session.to_owned(), Stream::Stderr))
            .map_or(0, |window| window.model);
        (stdout, stderr)
    }

    /// Reconciles the Space's background sessions with a Computer's sync.
    ///
    /// Sessions the Computer names are refreshed, and their windows reconcile
    /// without discarding a withheld tail this process still holds. Sessions
    /// the Space counted as running but the Computer no longer holds are
    /// returned so the caller can record their end: a lost `ProcessEnded` must
    /// not leave a durable row that a future restart treats as live.
    pub(crate) fn sync_background(
        &self,
        computer: Id,
        synced: &[SyncedProcessSession],
    ) -> Vec<String> {
        let named: BTreeSet<&str> = synced
            .iter()
            .map(|session| session.session.as_str())
            .collect();
        let missing = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut missing = Vec::new();
            for (session, entry) in sessions.iter_mut() {
                if entry.background
                    && entry.computer == computer
                    && entry.active
                    && !named.contains(session.as_str())
                {
                    // The Computer no longer lists this session, so it stops
                    // counting as active work right away. Clearing it here
                    // also keeps a repeated sync or calibration sweep during
                    // the reconcile grace from scheduling another end for the
                    // same session.
                    entry.active = false;
                    missing.push(session.clone());
                }
            }
            for sync in synced {
                if let Some(entry) = sessions.get_mut(&sync.session)
                    && entry.computer == computer
                    && entry.background
                {
                    entry.active = sync.running;
                    entry.last_output = Instant::now();
                }
            }
            missing
        };
        // Every synced entry reconciles its window, including a session the
        // Computer reports as ended by a signal (`running == false` with no
        // exit code): the cursors still name the last byte the old connection
        // read, and a skipped reconcile would make the next read start at a
        // stale boundary.
        for sync in synced {
            self.reconcile_window(
                computer,
                &sync.session,
                sync.stdout_cursor,
                sync.stderr_cursor,
            );
        }
        missing
    }

    /// Reconciles one live window with the Computer's cursors.
    ///
    /// A window this process still holds is the authority on its withheld
    /// tail, even when the Computer moved on: losing the old connection's
    /// read answer is exactly the case where bytes are hidden, and wiping the
    /// window would answer a secret's suffix as ordinary text. If the Computer
    /// advanced, the window's Computer boundary moves with it, the Model's
    /// cursor stays where it was, and `after_gap` stays armed so the next read
    /// reports the bytes it can no longer show as lost. A missing window is a
    /// Space restart (or a session never read here), where nothing can be
    /// preserved and the window starts at the Computer's boundary.
    ///
    /// The whole decision and update happen under one lock: a concurrent read
    /// must never have its window cleared after it appended withheld bytes.
    pub(crate) fn reconcile_window(&self, computer: Id, session: &str, stdout: u64, stderr: u64) {
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for (stream, cursor) in [(Stream::Stdout, stdout), (Stream::Stderr, stderr)] {
            match windows.get_mut(&(computer, session.to_owned(), stream)) {
                Some(window) => {
                    if cursor > window.computer {
                        // The old read answer was lost after the Computer
                        // committed it. The withheld tail can no longer be
                        // proven to be ordinary text: a fragment may be the
                        // leading part of a secret whose rest was dropped, so
                        // it is reported lost with the gap instead of being
                        // answered as plain output.
                        window.gap += cursor - window.model;
                        window.model = cursor;
                        window.computer = cursor;
                        window.raw.clear();
                        window.after_gap = true;
                    } else if cursor < window.computer {
                        // The Computer is behind this window; keep the
                        // boundary and let the next read report a gap rather
                        // than pretend continuity.
                        window.after_gap = true;
                    }
                }
                None => {
                    windows.insert(
                        (computer, session.to_owned(), stream),
                        Window {
                            raw: String::new(),
                            computer: cursor,
                            model: cursor,
                            after_gap: true,
                            gap: 0,
                        },
                    );
                }
            }
        }
    }

    /// Corrects the background sessions one owner holds on one Computer.
    ///
    /// Returns the sessions that were counted as running but the Computer no
    /// longer lists, exactly like [`Self::sync_background`].
    pub(crate) fn reconcile_background(
        &self,
        computer: Id,
        owner_key: &str,
        checked: &[String],
        listed: &[neha_computer::local::ProcessInfo],
    ) -> Vec<String> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut ended = Vec::new();
        for session in checked {
            let Some(entry) = sessions.get_mut(session) else {
                continue;
            };
            if entry.computer != computer
                || !entry.background
                || entry.owner_key.as_deref() != Some(owner_key)
                || !entry.active
            {
                continue;
            }
            if !listed
                .iter()
                .any(|info| !info.exited && info.session == *session)
            {
                entry.active = false;
                ended.push(session.clone());
            }
        }
        ended
    }

    /// Records that one session just produced output.
    pub(crate) fn touch_output(&self, computer: Id, session: &str) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(entry) = sessions.get_mut(session)
            && entry.computer == computer
        {
            entry.last_output = Instant::now();
        }
    }

    /// Returns how long one session has been silent, when it is known.
    pub(crate) fn last_output_age_secs(&self, computer: Id, session: &str) -> Option<u64> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        sessions
            .get(session)
            .filter(|entry| entry.computer == computer)
            .map(|entry| entry.last_output.elapsed().as_secs())
    }

    /// Forgets a Run's sessions and returns the Computers they were on.
    ///
    /// The caller tells each Computer to end the Run's sessions: the Space
    /// cannot know how many the Computer still holds, and a Computer that
    /// reconnected meanwhile answers the notice harmlessly.
    pub(crate) fn run_ended(&self, run: Id) -> Vec<Id> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut computers: BTreeSet<Id> = sessions
            .values()
            .filter(|entry| entry.run == Some(run))
            .map(|entry| entry.computer)
            .collect();
        sessions.retain(|_, entry| entry.run != Some(run));
        if let Some(known) = self
            .runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&run)
        {
            computers.extend(known.computers);
        }
        self.early_ends
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|ended| ended.run != Some(run));
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.retain(|(_, session, _), _| sessions.contains_key(session));
        drop(windows);
        drop(sessions);
        computers.into_iter().collect()
    }
}

/// Cuts `limit` down to the nearest character boundary of `text`.
///
/// A window holds text, not bytes, so a limit that lands inside a character
/// must not split it: the answer stops before that character and the rest
/// waits for the next read.
pub(crate) fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut limit = limit.min(text.len());
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit
}

/// Ends the sessions of every Run that has finished.
///
/// A Run's terminal event is the one place every path meets: a stop, a
/// cancellation, a failure, and a normal end all record it. The task follows
/// that stream instead of each caller, so a session cannot outlive its Run
/// because one end path forgot it. A periodic sweep covers a broadcast the
/// task was too far behind to receive.
pub(crate) fn spawn(
    plane: Arc<CommandPlane>,
    mut stopping: broadcast::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut events = plane.events.subscribe();
        let interval = if cfg!(any(test, feature = "test-support")) {
            std::time::Duration::from_millis(250)
        } else {
            std::time::Duration::from_secs(30)
        };
        let mut sweep = tokio::time::interval(interval);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
                _ = sweep.tick() => {
                    sweep_finished(&plane);
                    // An in-process Computer has no daemon loop of its own, so
                    // this sweep also reclaims its exited background sessions.
                    plane.process_sessions().reclaim_in_process_background();
                    // A notice can be lost only if the Computer's channel
                    // breaks, and a broken channel is corrected on disconnect;
                    // the sweep still asks every Computer that has active
                    // sessions what it really runs, so a missed notice cannot
                    // keep a Worker awake for the rest of the Run.
                    tokio::spawn(calibrate(Arc::clone(&plane)));
                    // Hosted lifetimes and exited tombstones are enforced here
                    // as well as on the Computer: a Worker this Space failed to
                    // stop must not keep billing for a forgotten process.
                    tokio::spawn(crate::bot::process_events::sweep(Arc::clone(&plane)));
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        if let Ok(neha::record::EventData::RunFinished(finished)) =
                            event.kind.decode(&event.data)
                            && let neha::record::Author::Bot(bot) = event.author
                        {
                            end_run(&plane, bot, finished.run);
                        }
                    }
                    // A sweep catches every Run whose end the task missed.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        sweep_finished(&plane);
                        tokio::spawn(calibrate(Arc::clone(&plane)));
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    })
}

/// Ends the sessions of every Run the record no longer calls active.
fn sweep_finished(plane: &CommandPlane) {
    let runs = plane.process_sessions().known_runs();
    if runs.is_empty() {
        return;
    }
    let mut finished: Vec<(Option<Id>, Id)> = Vec::new();
    {
        let Ok(state) = plane.state.read() else {
            return;
        };
        for (run, tracked_bot) in runs {
            match state.runs.get(&run) {
                Some(view) if view.status.is_active() => continue,
                Some(view) => finished.push((Some(view.bot), run)),
                // Absent from `state.runs`: the Run was evicted from the
                // bounded run map or its Bot was deleted. End its sessions so
                // neither the registry nor the Computer leaks them forever.
                None => finished.push((tracked_bot, run)),
            }
        }
    }
    for (bot, run) in finished {
        match bot {
            Some(bot) => end_run(plane, bot, run),
            None => {
                // Only `opening()` was called before the Run vanished from
                // `state.runs`; drop its stale tracking entry.
                let _ = plane.process_sessions().run_ended(run);
            }
        }
    }
}

/// Asks every Computer with active sessions what it really runs.
///
/// A session's natural-end notice can be lost only with the channel that
/// carried it, and a disconnect corrects all of that channel's sessions. This
/// sweep is the belt to that braces: a Computer still connected answers its
/// own list, and a session it no longer runs stops counting as work.
async fn calibrate(plane: Arc<CommandPlane>) {
    let sessions = plane.process_sessions();
    let active = sessions.active_sessions();
    let mut groups: std::collections::HashMap<(Id, Id, Id), Vec<String>> =
        std::collections::HashMap::new();
    for (computer, bot, run, session) in active {
        groups
            .entry((computer, bot, run))
            .or_default()
            .push(session);
    }
    for ((computer, bot, run), checked) in groups {
        if let Some(manager) = sessions.manager_if_any(computer) {
            let listed = manager
                .list(neha_computer::local::ProcessOwner {
                    bot: &bot.to_string(),
                    run: &run.to_string(),
                })
                .await;
            sessions.reconcile(computer, run, &checked, &listed.sessions);
            continue;
        }
        let Some(link) = plane.links.link(computer) else {
            continue;
        };
        if link.channel_version() < neha_computer::PROCESS_VERSION {
            continue;
        }
        let id = plane
            .links
            .ids()
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = link.request(
            id,
            neha_computer::HostFrame::ProcessList {
                id,
                bot: bot.to_string(),
                run: run.to_string(),
                owner_key: None,
                include_all_background: false,
            },
        );
        let Ok(crate::computer_link::Answer::ActionResult { result, .. }) =
            tokio::time::timeout(crate::computer_link::FRAME_TIMEOUT, request).await
        else {
            continue;
        };
        if result.status != neha_computer::ActionStatus::Succeeded {
            continue;
        }
        let Ok(listed) =
            serde_json::from_str::<neha_computer::ProcessListReply>(&result.output.text)
        else {
            continue;
        };
        sessions.reconcile(computer, run, &checked, &listed.sessions);
    }
    // Background sessions are grouped by their owner key instead of a Run:
    // the question to the Computer is "what does this Bot still run for this
    // owner", and a session the answer omits ended without its notice.
    let mut backgrounds: std::collections::HashMap<(Id, Id, String), Vec<String>> =
        std::collections::HashMap::new();
    for (computer, bot, owner, session) in sessions.active_background_sessions() {
        backgrounds
            .entry((computer, bot, owner))
            .or_default()
            .push(session);
    }
    for ((computer, bot, owner), checked) in backgrounds {
        if let Some(manager) = sessions.manager_if_any(computer) {
            let listed = manager
                .list_for(&bot.to_string(), "", Some(&owner), true)
                .await;
            for session in
                sessions.reconcile_background(computer, &owner, &checked, &listed.sessions)
            {
                let Some(deps) = sessions.event_scope().and_then(|scope| scope.upgrade()) else {
                    continue;
                };
                tokio::spawn(async move {
                    crate::bot::process_events::ended_elsewhere(
                        &deps,
                        computer,
                        session,
                        "the Computer no longer holds this process",
                    )
                    .await;
                });
            }
            continue;
        }
        let Some(link) = plane.links.link(computer) else {
            continue;
        };
        if link.channel_version() < neha_computer::PROCESS_BACKGROUND_VERSION {
            continue;
        }
        let id = plane
            .links
            .ids()
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = link.request(
            id,
            neha_computer::HostFrame::ProcessList {
                id,
                bot: bot.to_string(),
                run: String::new(),
                owner_key: Some(owner.clone()),
                include_all_background: true,
            },
        );
        let Ok(crate::computer_link::Answer::ActionResult { result, .. }) =
            tokio::time::timeout(crate::computer_link::FRAME_TIMEOUT, request).await
        else {
            continue;
        };
        if result.status != neha_computer::ActionStatus::Succeeded {
            continue;
        }
        let Ok(listed) =
            serde_json::from_str::<neha_computer::ProcessListReply>(&result.output.text)
        else {
            continue;
        };
        for session in sessions.reconcile_background(computer, &owner, &checked, &listed.sessions) {
            let Some(deps) = sessions.event_scope().and_then(|scope| scope.upgrade()) else {
                continue;
            };
            tokio::spawn(async move {
                crate::bot::process_events::ended_elsewhere(
                    &deps,
                    computer,
                    session,
                    "the Computer no longer holds this process",
                )
                .await;
            });
        }
    }
}

/// Tells every Computer one Run used to end the Run's sessions.
fn end_run(plane: &CommandPlane, bot: Id, run: Id) {
    let sessions = plane.process_sessions();
    for computer in sessions.run_ended(run) {
        if let Some(manager) = sessions.manager_if_any(computer) {
            manager.cancel_run(neha_computer::local::ProcessOwner {
                bot: &bot.to_string(),
                run: &run.to_string(),
            });
            continue;
        }
        let Some(link) = plane.links.link(computer) else {
            continue;
        };
        if link.channel_version() < neha_computer::PROCESS_VERSION {
            continue;
        }
        // The notice must arrive: a Run's sessions must not outlive it, and a
        // bounded queue that refuses it closes the channel instead, which makes
        // the Computer end everything it started.
        link.notify_reliably(neha_computer::HostFrame::ProcessStopRun {
            bot: bot.to_string(),
            run: run.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;

    use super::{LaunchSecrets, MAX_USER_STOPPED, ProcessSessions};

    /// The empty startup rule set one registry test names.
    fn no_secrets() -> std::sync::Arc<LaunchSecrets> {
        std::sync::Arc::new(LaunchSecrets::default())
    }

    #[test]
    fn a_runs_end_names_every_computer_it_used_and_drops_its_sessions() {
        let sessions = ProcessSessions::default();
        let run = Id::new();
        let other = Id::new();
        let first = Id::new();
        let second = Id::new();
        sessions.opened(first, Id::new(), run, "process-1", no_secrets(), None);
        sessions.opened(first, Id::new(), run, "process-2", no_secrets(), None);
        sessions.opened(second, Id::new(), run, "process-3", no_secrets(), None);
        sessions.opened(first, Id::new(), other, "process-4", no_secrets(), None);
        assert_eq!(sessions.active(first), 3);
        assert_eq!(sessions.active(second), 1);

        let mut computers = sessions.run_ended(run);
        computers.sort_unstable();
        let mut expected = vec![first, second];
        expected.sort_unstable();
        assert_eq!(computers, expected, "every Computer the Run used is named");
        assert_eq!(
            sessions.active(first),
            1,
            "another Run's session still counts"
        );
        assert_eq!(sessions.active(second), 0);
        assert!(
            sessions.run_ended(run).is_empty(),
            "a second end finds nothing to tell"
        );
    }

    /// A replacement connection drops the old connection's sessions, and the
    /// old handler's later disconnect must not touch the new connection's.
    #[test]
    fn a_replacement_clears_the_old_generation_only() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        sessions.connected(computer, "old".to_owned());
        sessions.opened(computer, bot, run, "old-session", no_secrets(), None);
        assert_eq!(sessions.active(computer), 1);
        sessions.connected(computer, "new".to_owned());
        assert_eq!(
            sessions.active(computer),
            0,
            "the replaced connection's count is gone before its handler ends"
        );
        sessions.opened(computer, bot, run, "new-session", no_secrets(), None);
        sessions.disconnected(computer, "old");
        assert_eq!(
            sessions.active(computer),
            1,
            "the old handler cannot clear the new connection's sessions"
        );
        sessions.disconnected(computer, "new");
        assert_eq!(sessions.active(computer), 0);
    }

    /// A channel that ends ends every session it started, so none of them may
    /// keep its Computer active any more. A read window stays until the Run's
    /// end answers the Computer's own refusal.
    #[test]
    fn a_disconnected_computer_ends_its_active_sessions() {
        let sessions = ProcessSessions::default();
        let run = Id::new();
        let first = Id::new();
        let second = Id::new();
        sessions.connected(first, "generation-a".to_owned());
        sessions.connected(second, "generation-b".to_owned());
        sessions.opened(first, Id::new(), run, "computer-a-1", no_secrets(), None);
        sessions.opened(second, Id::new(), run, "computer-b-1", no_secrets(), None);
        assert_eq!(sessions.active(first), 1);
        sessions.disconnected(first, "generation-a");
        assert_eq!(
            sessions.active(first),
            0,
            "the closed channel's sessions end"
        );
        assert_eq!(
            sessions.active(second),
            1,
            "another Computer's channel still runs its session"
        );
        assert_eq!(
            sessions.cursors(first, "computer-a-1"),
            (0, 0),
            "the window stays for a late read"
        );
    }

    /// An exit notice can overtake its start answer. The session is registered
    /// inactive rather than counted as work the Computer does not run.
    #[test]
    fn an_exit_before_the_start_answer_is_kept() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        sessions.ended(computer, run, "computer-a-1", None);
        sessions.opened(computer, bot, run, "computer-a-1", no_secrets(), None);
        assert_eq!(
            sessions.active(computer),
            0,
            "a session that ended before its start answer was never active"
        );
        assert_eq!(
            sessions.cursors(computer, "computer-a-1"),
            (0, 0),
            "its window is still there for the final read"
        );
        // A later exit notice is not kept after the session is known.
        sessions.ended(computer, run, "computer-a-1", None);
        assert_eq!(sessions.active(computer), 0);
    }

    /// Concurrent stops share one mark: it survives while any attempt is
    /// pending or has succeeded, and leaves when every attempt failed. A mark
    /// belongs to its Computer, and forgetting the session drops it.
    #[test]
    fn concurrent_user_stops_keep_the_mark_until_every_attempt_settles() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let other = Id::new();
        sessions.mark_user_stopped(computer, "bg-1");
        sessions.mark_user_stopped(computer, "bg-1");
        assert!(
            !sessions.take_user_stopped(other, "bg-1"),
            "a mark belongs to its Computer"
        );
        // The second stop fails while the first is still in flight: the mark
        // must stay for the first attempt.
        sessions.finish_user_stop(computer, "bg-1", false);
        assert!(sessions.peek_user_stopped(computer, "bg-1"));
        // The first then fails too: no attempt stopped the process.
        sessions.finish_user_stop(computer, "bg-1", false);
        assert!(!sessions.take_user_stopped(computer, "bg-1"));

        // The first stop fails while a concurrent stop succeeds: the success
        // keeps the mark even though the inserting attempt failed.
        sessions.mark_user_stopped(computer, "bg-2");
        sessions.mark_user_stopped(computer, "bg-2");
        sessions.finish_user_stop(computer, "bg-2", true);
        sessions.finish_user_stop(computer, "bg-2", false);
        assert!(
            sessions.take_user_stopped(computer, "bg-2"),
            "a failure must not roll back another attempt's success"
        );

        sessions.mark_user_stopped(computer, "bg-3");
        sessions.finish_user_stop(computer, "bg-3", true);
        assert!(sessions.peek_user_stopped(computer, "bg-3"));
        assert!(
            sessions.take_user_stopped(computer, "bg-3"),
            "a terminal path consumes the settled mark"
        );
        assert!(!sessions.take_user_stopped(computer, "bg-3"));

        sessions.mark_user_stopped(computer, "bg-4");
        sessions.forget_background(computer, "bg-4");
        assert!(
            !sessions.take_user_stopped(computer, "bg-4"),
            "forgetting a background session drops its mark"
        );
    }

    /// The stop-mark table is bounded: a Computer that invents session ids
    /// cannot grow it without limit, and the newest mark still lands.
    #[test]
    fn user_stop_marks_are_bounded() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        for index in 0..MAX_USER_STOPPED {
            sessions.mark_user_stopped(computer, &format!("bg-{index}"));
        }
        sessions.mark_user_stopped(computer, "bg-fresh");
        assert!(
            sessions.peek_user_stopped(computer, "bg-fresh"),
            "a fresh mark evicts an older one instead of being dropped"
        );
        let kept = (0..MAX_USER_STOPPED)
            .filter(|index| sessions.take_user_stopped(computer, &format!("bg-{index}")))
            .count();
        assert_eq!(
            kept,
            MAX_USER_STOPPED - 1,
            "only one old mark was evicted for the fresh one"
        );
        assert!(sessions.take_user_stopped(computer, "bg-fresh"));
    }

    /// The reported flag belongs to one live mark: a new mark starts false, a
    /// successful note marks it, and a rolled-back or consumed mark forgets it.
    #[test]
    fn user_stop_report_flag_follows_the_live_mark() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        sessions.note_user_stop_reported(computer, "bg-1");
        assert!(
            !sessions.user_stop_reported(computer, "bg-1"),
            "noting an absent mark creates nothing"
        );
        sessions.mark_user_stopped(computer, "bg-1");
        assert!(
            !sessions.user_stop_reported(computer, "bg-1"),
            "a fresh mark has not reported its cause"
        );
        sessions.note_user_stop_reported(computer, "bg-1");
        assert!(sessions.user_stop_reported(computer, "bg-1"));
        sessions.finish_user_stop(computer, "bg-1", false);
        assert!(
            !sessions.user_stop_reported(computer, "bg-1"),
            "a failed-only attempt removes the mark with its report flag"
        );
        sessions.mark_user_stopped(computer, "bg-1");
        assert!(
            !sessions.user_stop_reported(computer, "bg-1"),
            "a new mark after rollback starts unreported"
        );
        sessions.note_user_stop_reported(computer, "bg-1");
        assert!(sessions.take_user_stopped(computer, "bg-1"));
        assert!(
            !sessions.user_stop_reported(computer, "bg-1"),
            "consuming the mark drops its report flag"
        );
    }

    /// One session as a Computer lists it.
    fn listed(session: &str, exited: bool) -> neha_computer::local::ProcessInfo {
        neha_computer::local::ProcessInfo {
            session: session.to_owned(),
            command: String::new(),
            label: None,
            background: false,
            owner_key: None,
            pty: false,
            watch_armed: false,
            notify_on_exit: false,
            exited,
            stdout_cursor: 0,
            stderr_cursor: 0,
        }
    }

    /// The calibration sweep takes a session the Computer no longer lists out
    /// of the active count, and leaves sessions the answer did not cover.
    #[test]
    fn a_calibration_corrects_only_the_sessions_it_asked_about() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        sessions.opened(computer, bot, run, "known", no_secrets(), None);
        sessions.opened(computer, bot, run, "ended", no_secrets(), None);
        let checked = vec!["known".to_owned(), "ended".to_owned()];
        assert_eq!(
            sessions.reconcile(computer, run, &checked, &[listed("known", false)]),
            1
        );
        assert_eq!(sessions.active(computer), 1);
        // A session opened after the question was asked is not judged by it.
        sessions.opened(computer, bot, run, "late", no_secrets(), None);
        assert_eq!(
            sessions.reconcile(computer, run, &["known".to_owned()], &[]),
            1,
            "the probe's snapshot no longer includes the late session"
        );
        assert_eq!(
            sessions.active(computer),
            1,
            "the late session stays counted"
        );
    }

    /// A Computer keeps a session it no longer runs so that the output can
    /// still be read. A listing that still names such a session must correct
    /// the count: an exit notice can be missed, and the calibration is then
    /// the only way the count comes down.
    #[test]
    fn a_calibration_takes_no_kept_record_for_running_work() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        sessions.opened(computer, bot, run, "kept", no_secrets(), None);
        assert_eq!(sessions.active(computer), 1);
        let checked = ["kept".to_owned()];
        assert_eq!(
            sessions.reconcile(computer, run, &checked, &[listed("kept", true)]),
            1,
            "a session the Computer only keeps is not work it runs"
        );
        assert_eq!(sessions.active(computer), 0);
    }

    /// An answer or a notice that arrives after its connection was replaced
    /// belongs to the replaced connection: it registers nothing and is
    /// forgotten. Its sessions were dropped when the successor greeted, and
    /// its ids cannot name the successor's.
    #[test]
    fn a_late_answer_from_a_replaced_connection_registers_nothing() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        sessions.connected(computer, "old".to_owned());
        sessions.connected(computer, "new".to_owned());
        assert!(
            !sessions.opened(computer, bot, run, "old-1", no_secrets(), Some("old")),
            "a late start answer of the replaced connection is refused"
        );
        assert_eq!(sessions.active(computer), 0);
        assert!(
            sessions.launch_secrets(computer, "old-1").is_none(),
            "no startup rule is kept for it"
        );
        // Had the stale notice been kept, the registration that follows
        // would have found it and started inactive.
        sessions.ended(computer, run, "old-2", Some("old"));
        assert!(
            sessions.opened(computer, bot, run, "old-2", no_secrets(), None),
            "the current connection's answer registers"
        );
        assert_eq!(
            sessions.active(computer),
            1,
            "a stale exit notice is not held against a later registration"
        );
        // The current connection's own notice is kept as before.
        sessions.ended(computer, run, "new-1", Some("new"));
        assert!(sessions.opened(computer, bot, run, "new-1", no_secrets(), None));
        assert_eq!(
            sessions.active(computer),
            1,
            "the session whose exit the current connection reported is not active"
        );
    }

    /// An exit notice can overtake its start answer. Whichever of the two
    /// arrives first, the session ends up registered and not active, and no
    /// notice is left behind.
    #[test]
    fn an_exit_notice_and_its_start_answer_merge_in_either_order() {
        let sessions = std::sync::Arc::new(ProcessSessions::default());
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        for round in 0..400 {
            let session = format!("session-{round}");
            let start = std::sync::Arc::new(std::sync::Barrier::new(2));
            let register = std::thread::spawn({
                let sessions = std::sync::Arc::clone(&sessions);
                let start = std::sync::Arc::clone(&start);
                let session = session.clone();
                move || {
                    start.wait();
                    sessions.opened(computer, bot, run, &session, no_secrets(), None);
                }
            });
            let end = std::thread::spawn({
                let sessions = std::sync::Arc::clone(&sessions);
                let start = std::sync::Arc::clone(&start);
                let session = session.clone();
                move || {
                    start.wait();
                    sessions.ended(computer, run, &session, None);
                }
            });
            register.join().unwrap();
            end.join().unwrap();
            assert_eq!(
                sessions.active(computer),
                0,
                "round {round}: a session whose exit was reported is never active"
            );
        }
        assert_eq!(
            sessions
                .early_ends
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .len(),
            0,
            "no notice outlives the registration it waited for"
        );
    }

    #[test]
    fn an_ended_session_stops_counting_while_its_window_stays_readable() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let run = Id::new();
        sessions.opened(computer, Id::new(), run, "process-1", no_secrets(), None);
        assert_eq!(sessions.active(computer), 1);
        sessions.ended(computer, run, "process-1", None);
        assert_eq!(
            sessions.active(computer),
            0,
            "an ended session no longer keeps the Computer awake"
        );
        // The window stays until the Model reads the exit's last output.
        let cursors = sessions.cursors(computer, "process-1");
        assert_eq!(cursors, (0, 0));
        sessions.finished(computer, "process-1");
        // The Run still remembers the Computer: the Computer may hold a
        // session this process forgot, so its end still sends the notice.
        assert_eq!(sessions.run_ended(run), vec![computer]);
    }

    #[test]
    fn ring_eviction_gap_strips_leading_secret_suffix_in_space_window() {
        use neha_computer::{ProcessChunk, ProcessReply};

        let secret = "vault-ring-wrap-secret-9876543210";
        let scrubber = crate::bot::run::redaction::Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = ProcessSessions::default();
        let computer = Id::new();

        // Simulate a 512 KiB ring wrap where the first byte of `secret` was
        // evicted (`lost_bytes = 1`, `524_288 - L + 1` filler bytes followed),
        // leaving the trailing `L - 1` bytes at the start of the delivered chunk.
        let suffix = &secret[1..];
        let filler_len = 524_288 - secret.len() + 1;
        let page_filler = "x".repeat(1024);
        let delivered = format!("{suffix}{page_filler}");
        let reply = ProcessReply {
            watch_id: None,
            session: "session-evicted".to_owned(),
            stdout: ProcessChunk {
                cursor: 0,
                next_cursor: 1 + delivered.len() as u64,
                text: delivered,
                lost_bytes: 1,
                at_end: false,
            },
            stderr: ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let windowed = sessions
            .windowed(computer, Some((0, 0)), reply, &scrubber)
            .expect("windowed answers");
        assert!(
            !windowed.stdout.text.contains(suffix)
                && !windowed.stdout.text.contains("ring-wrap-secret"),
            "evicted secret suffix leaked through Space window: {:?}",
            &windowed.stdout.text[..windowed.stdout.text.len().min(64)]
        );
        assert_eq!(windowed.stdout.text, page_filler);
        assert_eq!(
            windowed.stdout.lost_bytes,
            secret.len() as u64,
            "the 1 evicted byte plus the L-1 stripped suffix bytes both count as lost"
        );
        assert_eq!(windowed.stdout.cursor, secret.len() as u64);
        assert_eq!(
            windowed.stdout.next_cursor,
            secret.len() as u64 + page_filler.len() as u64
        );
        // Sanity: the simulated ring size equals 512 KiB.
        assert_eq!(suffix.len() + filler_len, 524_288);

        // Also cover a zero-text gap chunk followed by the suffix on the next
        // chunk (e.g. stderr got 0 budget on the first read after eviction).
        let second_computer = Id::new();
        let gap_empty = ProcessReply {
            watch_id: None,
            session: "session-evicted-2".to_owned(),
            stdout: ProcessChunk {
                cursor: 0,
                next_cursor: 1,
                text: String::new(),
                lost_bytes: 1,
                at_end: false,
            },
            stderr: ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let first = sessions
            .windowed(second_computer, Some((0, 0)), gap_empty, &scrubber)
            .expect("empty gap chunk answers");
        assert_eq!(first.stdout.next_cursor, 1);
        let follow = ProcessReply {
            watch_id: None,
            session: "session-evicted-2".to_owned(),
            stdout: ProcessChunk {
                cursor: 1,
                next_cursor: 1 + suffix.len() as u64 + 4,
                text: format!("{suffix}xxxx"),
                lost_bytes: 0,
                at_end: true,
            },
            stderr: ProcessChunk::default(),
            exited: true,
            exit_code: Some(0),
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let second = sessions
            .windowed(
                second_computer,
                Some((first.stdout.next_cursor, 0)),
                follow,
                &scrubber,
            )
            .expect("post-gap chunk answers");
        assert_eq!(second.stdout.text, "xxxx");
        assert_eq!(second.stdout.lost_bytes, suffix.len() as u64);

        // A short non-empty post-gap chunk (e.g. stderr getting a 10-byte
        // remaining budget with a middle slice `secret[1..11]` and
        // `at_end == false`) must withhold output rather than clearing
        // `after_gap` prematurely and leaking all `L - 1` trailing bytes.
        let third_computer = Id::new();
        let split_at = 10;
        let part1 = &suffix[..split_at];
        let part2 = &suffix[split_at..];
        let short_gap = ProcessReply {
            watch_id: None,
            session: "session-evicted-short".to_owned(),
            stdout: ProcessChunk {
                cursor: 0,
                next_cursor: 1 + part1.len() as u64,
                text: part1.to_owned(),
                lost_bytes: 1,
                at_end: false,
            },
            stderr: ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let first_short = sessions
            .windowed(third_computer, Some((0, 0)), short_gap, &scrubber)
            .expect("short post-gap chunk answers");
        assert!(
            first_short.stdout.text.is_empty(),
            "short post-gap middle slice must be withheld, got {:?}",
            first_short.stdout.text
        );
        assert_eq!(first_short.stdout.next_cursor, 1);

        let rest_gap = ProcessReply {
            watch_id: None,
            session: "session-evicted-short".to_owned(),
            stdout: ProcessChunk {
                cursor: 1 + part1.len() as u64,
                next_cursor: 1 + suffix.len() as u64 + 4,
                text: format!("{part2}xxxx"),
                lost_bytes: 0,
                at_end: true,
            },
            stderr: ProcessChunk::default(),
            exited: true,
            exit_code: Some(0),
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let second_short = sessions
            .windowed(
                third_computer,
                Some((first_short.stdout.next_cursor, 0)),
                rest_gap,
                &scrubber,
            )
            .expect("post-gap continuation answers");
        assert_eq!(second_short.stdout.text, "xxxx");
        assert!(
            !second_short.stdout.text.contains(part1) && !second_short.stdout.text.contains(part2),
            "no secret bytes may leak across short post-gap chunks"
        );
        assert_eq!(second_short.stdout.lost_bytes, suffix.len() as u64);

        // Overlapping self-bordered secret (`s1234567890s`): chunk 1 holds
        // `1234567890s1234567890s` (`lost_bytes: 1, at_end: false`), where
        // `trim_point` advances past the overlapping full match `(10, 22)` and
        // swallows byte 21 (`'s'`, the start of the next secret). The window
        // must hold chunk 1 and strip the entire overlapping chain on chunk 2.
        let overlap_secret = "s1234567890s";
        let overlap_scrubber =
            crate::bot::run::redaction::Scrubbed::new(None, &[overlap_secret.to_owned()]);
        let fourth_computer = Id::new();
        let overlap_chunk_1 = ProcessReply {
            watch_id: None,
            session: "session-evicted-overlap".to_owned(),
            stdout: ProcessChunk {
                cursor: 0,
                next_cursor: 1 + 22,
                text: "1234567890s1234567890s".to_owned(),
                lost_bytes: 1,
                at_end: false,
            },
            stderr: ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let overlap_first = sessions
            .windowed(
                fourth_computer,
                Some((0, 0)),
                overlap_chunk_1,
                &overlap_scrubber,
            )
            .expect("overlapping post-gap chunk 1 answers");
        assert!(
            overlap_first.stdout.text.is_empty(),
            "overlapping secret chunk 1 must be withheld, got {:?}",
            overlap_first.stdout.text
        );
        let overlap_chunk_2 = ProcessReply {
            watch_id: None,
            session: "session-evicted-overlap".to_owned(),
            stdout: ProcessChunk {
                cursor: 23,
                next_cursor: 23 + 11,
                text: "1234567890s".to_owned(),
                lost_bytes: 0,
                at_end: true,
            },
            stderr: ProcessChunk::default(),
            exited: true,
            exit_code: Some(0),
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        let overlap_second = sessions
            .windowed(
                fourth_computer,
                Some((overlap_first.stdout.next_cursor, 0)),
                overlap_chunk_2,
                &overlap_scrubber,
            )
            .expect("overlapping post-gap chunk 2 answers");
        assert!(
            overlap_second.stdout.text.is_empty(),
            "overlapping secret chain must emit zero secret bytes, got {:?}",
            overlap_second.stdout.text
        );
        assert_eq!(overlap_second.stdout.lost_bytes, 33);
    }

    /// A background session belongs to its owner key, not to a Run or a
    /// connection: neither a Run's end nor a disconnect may drop it.
    #[test]
    fn a_background_session_survives_run_end_and_disconnect() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let run = Id::new();
        sessions.connected(computer, "generation-a".to_owned());
        sessions.opened_background(computer, bot, "owner-a", "bg-1", None);
        assert_eq!(sessions.active(computer), 1);

        assert!(
            sessions.run_ended(run).is_empty(),
            "a background-only Run sends no Run stop notice"
        );
        assert_eq!(
            sessions.active(computer),
            1,
            "a Run's end does not touch another owner's background session"
        );
        sessions.disconnected(computer, "generation-a");
        assert_eq!(
            sessions.active(computer),
            1,
            "the background session outlives the channel"
        );
        // A Run-bound session still ends with its Run and its channel.
        sessions.opened(computer, bot, run, "run-1", no_secrets(), None);
        assert_eq!(sessions.run_ended(run), vec![computer]);
        assert_eq!(sessions.active(computer), 1);
        sessions.background_ended(computer, "bg-1");
        assert_eq!(sessions.active(computer), 0);
        assert_eq!(
            sessions.active_background_sessions().len(),
            0,
            "an ended background session is no longer live work"
        );
    }

    /// The Computer's reconnect sync is the boundary a restarted Space
    /// resumes from: the cursors are the Computer's, the withheld tail is
    /// empty, and the gap stays armed so a cut secret cannot leak.
    #[test]
    fn a_sync_aligns_a_background_window_and_reports_missing_sessions() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        sessions.opened_background(computer, bot, "owner-a", "bg-1", None);
        sessions.opened_background(computer, bot, "owner-a", "bg-gone", None);
        let missing = sessions.sync_background(
            computer,
            &[neha_computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: "owner-a".to_owned(),
                session: "bg-1".to_owned(),
                pty: true,
                running: true,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: 100,
                stderr_cursor: 7,
            }],
        );
        assert_eq!(missing, vec!["bg-gone".to_owned()]);
        assert_eq!(
            sessions.model_cursors(computer, "bg-1"),
            (100, 7),
            "the model continues at the Computer's boundary"
        );

        // A read from that boundary answers the next bytes; the gap flag only
        // holds a suffix that could complete a secret.
        let scrubber = crate::bot::run::redaction::Scrubbed::empty();
        let reply = neha_computer::ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: neha_computer::ProcessChunk {
                cursor: 100,
                next_cursor: 105,
                text: "hello".to_owned(),
                lost_bytes: 0,
                at_end: false,
            },
            stderr: neha_computer::ProcessChunk {
                cursor: 7,
                next_cursor: 7,
                text: String::new(),
                lost_bytes: 0,
                at_end: false,
            },
            exited: false,
            exit_code: None,
            signal: None,
            pty: true,
            screen: None,
            written: 0,
            note: None,
        };
        let reply = sessions
            .windowed(computer, Some((100, 7)), reply, &scrubber)
            .expect("a read from the synced cursors answers");
        assert_eq!(reply.stdout.text, "hello");
        assert_eq!(reply.stdout.cursor, 100);
        assert_eq!(reply.stdout.next_cursor, 105);

        // A screen read names no cursor and moves none: a fresh wake Run can
        // ask for the rendered terminal without knowing the restart boundary.
        let screen = neha_computer::ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: neha_computer::ProcessChunk::default(),
            stderr: neha_computer::ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: true,
            screen: Some(neha_computer::ProcessScreen {
                columns: 120,
                rows: 40,
                cursor_row: 0,
                cursor_col: 5,
                content: "ready".to_owned(),
                hash: 1,
            }),
            written: 0,
            note: None,
        };
        let screen = sessions
            .windowed(computer, Some((0, 0)), screen, &scrubber)
            .expect("a screen read after a sync answers");
        assert_eq!(
            screen.screen.as_ref().map(|screen| screen.content.as_str()),
            Some("ready"),
            "the rendered screen survives the cursor boundary"
        );
        assert_eq!(
            sessions.model_cursors(computer, "bg-1"),
            (105, 7),
            "a screen read moves no stream cursor"
        );

        // A stop names the Computer cursors the Space stopped reading at, so
        // it answers after a sync without a Model cursor check.
        let stopped = neha_computer::ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: neha_computer::ProcessChunk {
                cursor: 105,
                next_cursor: 105,
                text: String::new(),
                lost_bytes: 0,
                at_end: true,
            },
            stderr: neha_computer::ProcessChunk {
                cursor: 7,
                next_cursor: 7,
                text: String::new(),
                lost_bytes: 0,
                at_end: true,
            },
            exited: true,
            exit_code: Some(0),
            signal: None,
            pty: true,
            screen: None,
            written: 0,
            note: None,
        };
        let stopped = sessions
            .windowed(computer, None, stopped, &scrubber)
            .expect("a stop after a sync answers");
        assert!(stopped.exited);
    }

    /// A session a signal ended reports `running == false` with no exit code.
    /// Its cursors still reconcile: skipping it would leave the next read at a
    /// stale boundary and manufacture a cursor gap.
    #[test]
    fn a_signal_ended_sync_still_reconciles_its_window() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        sessions.opened_background(computer, bot, "owner-a", "bg-killed", None);
        sessions.sync_background(
            computer,
            &[neha_computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: "owner-a".to_owned(),
                session: "bg-killed".to_owned(),
                pty: false,
                running: false,
                exit_code: None,
                has_pending_exit_event: true,
                stdout_cursor: 40,
                stderr_cursor: 9,
            }],
        );
        assert_eq!(
            sessions.model_cursors(computer, "bg-killed"),
            (40, 9),
            "a signal-ended session's window follows the Computer's cursors"
        );
    }

    /// A sync that omits a registered background session clears its active
    /// count immediately, so a repeated sync during the reconcile grace does
    /// not report it missing again.
    #[test]
    fn a_sync_missing_session_stops_counting_as_active_work() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        sessions.opened_background(computer, bot, "owner-a", "bg-live", None);
        sessions.opened_background(computer, bot, "owner-a", "bg-gone", None);
        let synced = |session: &str| neha_computer::SyncedProcessSession {
            bot: bot.to_string(),
            owner_key: "owner-a".to_owned(),
            session: session.to_owned(),
            pty: false,
            running: true,
            exit_code: None,
            has_pending_exit_event: false,
            stdout_cursor: 0,
            stderr_cursor: 0,
        };
        let missing = sessions.sync_background(computer, &[synced("bg-live")]);
        assert_eq!(missing, vec!["bg-gone".to_owned()]);
        assert_eq!(
            sessions.active(computer),
            1,
            "the missing session stops counting during the grace"
        );
        assert_eq!(
            sessions.active_background_sessions().len(),
            1,
            "calibration no longer asks about the missing session"
        );
        assert!(
            sessions
                .sync_background(computer, &[synced("bg-live")])
                .is_empty(),
            "a repeated sync during the grace schedules no second end"
        );
    }

    /// A newer reconcile token or a running-sync invalidation supersedes the
    /// older token, and forgetting the session drops it as well.
    #[test]
    fn reconcile_tokens_reject_superseded_and_forgotten_ends() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let first = sessions.begin_reconcile(computer, "bg-1");
        assert!(sessions.reconcile_current(computer, "bg-1", first));
        let second = sessions.begin_reconcile(computer, "bg-1");
        assert!(
            !sessions.reconcile_current(computer, "bg-1", first),
            "a newer schedule supersedes the older deferred end"
        );
        assert!(sessions.reconcile_current(computer, "bg-1", second));
        sessions.invalidate_reconcile(computer, "bg-1");
        assert!(
            !sessions.reconcile_current(computer, "bg-1", second),
            "a running sync invalidates the pending end"
        );
        let older = sessions.begin_reconcile(computer, "bg-3");
        let newer = sessions.begin_reconcile(computer, "bg-3");
        sessions.cancel_reconcile(computer, "bg-3", older);
        assert!(
            sessions.reconcile_current(computer, "bg-3", newer),
            "cancelling a stale token leaves a newer schedule current"
        );
        sessions.cancel_reconcile(computer, "bg-3", newer);
        assert!(
            !sessions.reconcile_current(computer, "bg-3", newer),
            "cancelling the current token releases the session"
        );
        let forgotten = sessions.begin_reconcile(computer, "bg-2");
        sessions.forget_background(computer, "bg-2");
        assert!(
            !sessions.reconcile_current(computer, "bg-2", forgotten),
            "forgetting the session drops its reconcile token"
        );
    }

    /// A hydrated session whose sealed launch rules cannot be read keeps no
    /// rules to scrub with: its output must be withheld, never shown raw.
    #[test]
    fn a_hydrated_session_without_launch_rules_fails_closed() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let row = crate::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-1".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            acting_user_id: Id::new(),
            owner_key: "owner-a".to_owned(),
            label: String::new(),
            command_summary: String::new(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: crate::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
        };
        sessions.hydrate_background(&row, None);
        assert_eq!(sessions.active(computer), 1, "the process still counts");
        assert!(
            sessions.launch_secrets(computer, "bg-1").is_none(),
            "withheld output is the only fail-closed answer"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sweep_finished_cleans_evicted_deleted_and_multiple_finished_runs_in_one_pass() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let running = crate::server::start(home, 0).await.unwrap();
        let plane = std::sync::Arc::clone(&running.server.plane);
        let sessions = plane.process_sessions();

        let computer = Id::new();
        let active_bot = Id::new();
        let active_run = Id::new();
        let finished_bot_1 = Id::new();
        let finished_run_1 = Id::new();
        let finished_bot_2 = Id::new();
        let finished_run_2 = Id::new();
        let evicted_bot = Id::new();
        let evicted_run = Id::new();
        let opening_only_run = Id::new();

        // Populate `state.runs` with one active Run and two finished Runs;
        // `evicted_run` and `opening_only_run` are deliberately absent (evicted
        // or BotDeleted).
        let make_run = |id: Id, bot: Id, status: crate::state::RunStatus| crate::state::RunView {
            cwd_configured: false,
            id,
            chat: Id::new(),
            bot,
            acting: Id::new(),
            command: Id::new(),
            settles_command: true,
            origin: neha::record::RunOrigin::User,
            standing_work: None,
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: None,
            standing_manual: false,
            standing_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            allow_silent: false,
            message: Id::new(),
            thread_id: None,
            seq: neha::seq::Seq::ZERO,
            started: None,
            started_at: None,
            finished_at: None,
            status,
            reply: None,
            usage: None,
            usage_seq: neha::seq::Seq::ZERO,
            error: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            result: None,
            delivered: false,
            tainted: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
        };
        {
            let mut state = plane.state.write().unwrap();
            state.runs.insert(
                active_run,
                make_run(active_run, active_bot, crate::state::RunStatus::Running),
            );
            state.runs.insert(
                finished_run_1,
                make_run(
                    finished_run_1,
                    finished_bot_1,
                    crate::state::RunStatus::Succeeded,
                ),
            );
            state.runs.insert(
                finished_run_2,
                make_run(
                    finished_run_2,
                    finished_bot_2,
                    crate::state::RunStatus::Failed,
                ),
            );
        }

        sessions.opened(
            computer,
            active_bot,
            active_run,
            "s-active",
            no_secrets(),
            None,
        );
        sessions.opened(
            computer,
            finished_bot_1,
            finished_run_1,
            "s-fin-1",
            no_secrets(),
            None,
        );
        sessions.opened(
            computer,
            finished_bot_2,
            finished_run_2,
            "s-fin-2",
            no_secrets(),
            None,
        );
        sessions.opened(
            computer,
            evicted_bot,
            evicted_run,
            "s-evicted",
            no_secrets(),
            None,
        );
        sessions.opening(computer, evicted_bot, opening_only_run);
        assert_eq!(sessions.active(computer), 4);
        assert_eq!(sessions.known_runs().len(), 5);

        // One single sweep must end BOTH finished Runs AND the evicted Run AND
        // drop the opening-only Run, while keeping the active Run untouched.
        super::sweep_finished(&plane);

        assert_eq!(
            sessions.active(computer),
            1,
            "only the still-active Run's session should remain"
        );
        let remaining: Vec<Id> = sessions
            .known_runs()
            .into_iter()
            .map(|(run, _)| run)
            .collect();
        assert_eq!(
            remaining,
            vec![active_run],
            "every finished and evicted/deleted Run must be swept in one pass"
        );
        running.shutdown().await;
    }

    /// A wake Run whose context predates a Space restart asks from byte 0 while
    /// the re-aligned window starts at the Computer's cursor. The bytes in
    /// between are reported as lost output instead of an error the Model could
    /// never satisfy.
    #[test]
    fn a_read_before_the_synced_boundary_answers_the_lost_bytes() {
        use neha_computer::{ProcessChunk, ProcessReply};

        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        sessions.opened_background(computer, bot, "owner-a", "bg-1", None);
        sessions.sync_background(
            computer,
            &[neha_computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: "owner-a".to_owned(),
                session: "bg-1".to_owned(),
                pty: true,
                running: true,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: 100,
                stderr_cursor: 7,
            }],
        );
        let scrubber = crate::bot::run::redaction::Scrubbed::empty();
        let reply = ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: ProcessChunk {
                cursor: 100,
                next_cursor: 105,
                text: "hello".to_owned(),
                lost_bytes: 0,
                at_end: false,
            },
            stderr: ProcessChunk {
                cursor: 7,
                next_cursor: 7,
                text: String::new(),
                lost_bytes: 0,
                at_end: false,
            },
            exited: false,
            exit_code: None,
            signal: None,
            pty: true,
            screen: None,
            written: 0,
            note: None,
        };
        let reply = sessions
            .windowed(computer, Some((0, 0)), reply, &scrubber)
            .expect("a read from before the synced boundary answers the gap");
        assert_eq!(reply.stdout.text, "hello");
        assert_eq!(reply.stdout.cursor, 100);
        assert_eq!(reply.stdout.next_cursor, 105);
        assert_eq!(
            reply.stdout.lost_bytes, 100,
            "the bytes the restart could not deliver are lost output"
        );
    }
    /// A transient reconnect must not throw away the withheld tail of a live
    /// window. The Computer's cursor is where it last answered this Space, so a
    /// sync at that same cursor carries no news; only a missing window (a Space
    /// restart) starts over at the Computer's boundary.
    #[test]
    fn a_reconnect_sync_keeps_a_withheld_tail() {
        use neha_computer::{ProcessChunk, ProcessReply};

        let secret = "vault-reconnect-secret-1234567890";
        let scrubber = crate::bot::run::redaction::Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let bot = Id::new();
        sessions.opened_background(computer, bot, "owner-a", "bg-1", None);
        let half = secret.len() / 2;
        let first = sessions
            .windowed(
                computer,
                None,
                ProcessReply {
                    watch_id: None,
                    session: "bg-1".to_owned(),
                    stdout: ProcessChunk {
                        cursor: 0,
                        next_cursor: half as u64,
                        text: secret[..half].to_owned(),
                        lost_bytes: 0,
                        at_end: false,
                    },
                    stderr: ProcessChunk::default(),
                    exited: false,
                    exit_code: None,
                    signal: None,
                    pty: false,
                    screen: None,
                    written: 0,
                    note: None,
                },
                &scrubber,
            )
            .expect("a partial secret is withheld");
        assert!(
            first.stdout.text.is_empty(),
            "half a secret is not answered"
        );
        assert_eq!(sessions.model_cursors(computer, "bg-1"), (0, 0));

        sessions.sync_background(
            computer,
            &[neha_computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: "owner-a".to_owned(),
                session: "bg-1".to_owned(),
                pty: false,
                running: true,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: half as u64,
                stderr_cursor: 0,
            }],
        );
        assert_eq!(
            sessions.model_cursors(computer, "bg-1"),
            (0, 0),
            "a reconnect at the same cursor keeps the withheld bytes"
        );

        let second = sessions
            .windowed(
                computer,
                Some((0, 0)),
                ProcessReply {
                    watch_id: None,
                    session: "bg-1".to_owned(),
                    stdout: ProcessChunk {
                        cursor: half as u64,
                        next_cursor: secret.len() as u64,
                        text: secret[half..].to_owned(),
                        lost_bytes: 0,
                        at_end: false,
                    },
                    stderr: ProcessChunk::default(),
                    exited: false,
                    exit_code: None,
                    signal: None,
                    pty: false,
                    screen: None,
                    written: 0,
                    note: None,
                },
                &scrubber,
            )
            .expect("the completed secret is scrubbed");
        assert!(
            !second.stdout.text.contains(secret),
            "the whole secret is scrubbed, never leaked in halves"
        );
        assert_eq!(second.stdout.lost_bytes, 0, "no byte was lost");

        // The old connection's read answer can be lost after the Computer
        // committed it. The Sync then reports a cursor past this window's, but
        // the withheld prefix is still this process's to keep: only the bytes
        // between the prefix and the Computer's new boundary are gone.
        let advanced = ProcessSessions::default();
        advanced.opened_background(computer, bot, "owner-a", "bg-2", None);
        advanced
            .windowed(
                computer,
                None,
                ProcessReply {
                    watch_id: None,
                    session: "bg-2".to_owned(),
                    stdout: ProcessChunk {
                        cursor: 0,
                        next_cursor: half as u64,
                        text: secret[..half].to_owned(),
                        lost_bytes: 0,
                        at_end: false,
                    },
                    stderr: ProcessChunk::default(),
                    exited: false,
                    exit_code: None,
                    signal: None,
                    pty: false,
                    screen: None,
                    written: 0,
                    note: None,
                },
                &scrubber,
            )
            .expect("the prefix is withheld");
        advanced.sync_background(
            computer,
            &[neha_computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: "owner-a".to_owned(),
                session: "bg-2".to_owned(),
                pty: false,
                running: true,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: half as u64 + 5,
                stderr_cursor: 0,
            }],
        );
        assert_eq!(
            advanced.model_cursors(computer, "bg-2"),
            (half as u64 + 5, 0),
            "the lost answer's boundary is the Model's new position"
        );
        let after_gap = advanced
            .windowed(
                computer,
                Some((half as u64 + 5, 0)),
                ProcessReply {
                    watch_id: None,
                    session: "bg-2".to_owned(),
                    stdout: ProcessChunk {
                        cursor: half as u64 + 5,
                        next_cursor: half as u64 + 8,
                        text: "xyz".to_owned(),
                        lost_bytes: 0,
                        at_end: false,
                    },
                    stderr: ProcessChunk::default(),
                    exited: false,
                    exit_code: None,
                    signal: None,
                    pty: false,
                    screen: None,
                    written: 0,
                    note: None,
                },
                &scrubber,
            )
            .expect("the next read resumes at the Computer's boundary");
        assert_eq!(
            after_gap.stdout.lost_bytes,
            half as u64 + 5,
            "the withheld prefix cannot be proven safe across the gap, so it is lost too"
        );
        assert!(
            !after_gap.stdout.text.contains(&secret[..half]),
            "a secret prefix never returns as ordinary output across a gap"
        );
        assert_eq!(
            after_gap.stdout.cursor,
            half as u64 + 5,
            "the answer starts at the Computer's new boundary"
        );
        assert_eq!(
            after_gap.stdout.next_cursor,
            after_gap.stdout.cursor + after_gap.stdout.text.len() as u64,
            "the cursor counts exactly the bytes the answer carries"
        );
    }
}
