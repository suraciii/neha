//! The managed process sessions one Space process knows about.
//!
//! A session lives on a Computer, but the Space still holds three things about
//! it: which Computer a Run used, how many sessions keep that Computer active,
//! and the raw output tail it has not shown the Model yet. The tail is what
//! makes a secret split across two reads harmless: a byte is only answered
//! once enough following output arrived to scrub the whole match.
//!
//! Nothing here is recorded. A Space restart forgets the sessions, and the
//! Computer's channel end cleans up what it started.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha_computer::{ProcessManager, ProcessReply};
use tokio::sync::broadcast;

use crate::commands::CommandPlane;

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
    run: Id,
    active: bool,
    /// The connection generation that started the session.
    ///
    /// A replaced connection's sessions are dropped by generation, not by
    /// Computer: a reconnect must not leave the old connection's count behind,
    /// and the old connection's late disconnect must not touch the new one.
    connection: Option<String>,
    /// The redaction rules the session started under.
    secrets: Arc<LaunchSecrets>,
}

/// A session that ended before its start answer registered it.
struct EarlyEnd {
    computer: Id,
    run: Id,
    session: String,
    connection: Option<String>,
}

/// How many too-early exit notices one Space process keeps.
///
/// A notice can only arrive before its START while both frames are in flight;
/// the bound keeps a Computer that invents session ids from growing memory.
const MAX_EARLY_ENDS: usize = 32;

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
    /// The current connection generation of each Computer.
    generations: Mutex<HashMap<Id, String>>,
}

impl ProcessSessions {
    /// Returns the session manager of a Computer this process runs itself.
    ///
    /// A Computer that runs in this process has no channel, so the Space owns
    /// its sessions directly and keeps the manager across the Run's actions.
    pub(crate) fn manager(&self, computer: Id) -> Arc<ProcessManager> {
        let mut managers = self
            .managers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Arc::clone(managers.entry(computer).or_insert_with(|| {
            // The session id names the Computer and a random generation, so
            // two in-process Computers -- or two managers of one Computer --
            // never answer to the same id.
            let generation = format!("{:032x}", rand::random::<u128>());
            self.generations
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(computer, generation.clone());
            Arc::new(ProcessManager::with_scope(format!(
                "{computer}-{generation}"
            )))
        }))
    }

    /// Returns the manager a Computer already has, when it has one.
    fn manager_if_any(&self, computer: Id) -> Option<Arc<ProcessManager>> {
        self.managers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .cloned()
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
                    run,
                    active: !ended_early,
                    connection: current,
                    secrets,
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
            .map(|entry| Arc::clone(&entry.secrets))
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
            entry.active = false;
            return;
        }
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
            run,
            session: session.to_owned(),
            connection: current,
        });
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
                        .find(|entry| entry.run == run)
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
            .filter(|(_, entry)| entry.computer == computer && stale(&entry.connection))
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
                !removed.contains(&ended.session) && !stale(&ended.connection)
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
            .filter(|(_, entry)| entry.active)
            .map(|(session, entry)| (entry.computer, entry.bot, entry.run, session.clone()))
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
            if entry.computer != computer || entry.run != run || !entry.active {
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
        for (stream, key) in &keys {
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
                    return Err(format!(
                        "this session's read cursor is out of date: the Model asked for byte {asked} but the Space is at byte {model_cursor}. Read the session again from its start"
                    ));
                }
            }
        }
        // Commit both streams. The answer's byte budget is shared: stdout is
        // read first, exactly as the Computer orders its own increments.
        let mut budget = neha_computer::local::MAX_PROCESS_READ_BYTES;
        for (stream, key) in &keys {
            let chunk = match stream {
                Stream::Stdout => &mut reply.stdout,
                Stream::Stderr => &mut reply.stderr,
            };
            let window = windows.entry(key.clone()).or_default();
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
            .filter(|entry| entry.run == run)
            .map(|entry| entry.computer)
            .collect();
        sessions.retain(|_, entry| entry.run != run);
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
            .retain(|ended| ended.run != run);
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
                    // A notice can be lost only if the Computer's channel
                    // breaks, and a broken channel is corrected on disconnect;
                    // the sweep still asks every Computer that has active
                    // sessions what it really runs, so a missed notice cannot
                    // keep a Worker awake for the rest of the Run.
                    tokio::spawn(calibrate(Arc::clone(&plane)));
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

    use super::{LaunchSecrets, ProcessSessions};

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

    /// One session as a Computer lists it.
    fn listed(session: &str, exited: bool) -> neha_computer::local::ProcessInfo {
        neha_computer::local::ProcessInfo {
            session: session.to_owned(),
            command: String::new(),
            pty: false,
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
        let scrubber = crate::bot::commands::runs::Scrubbed::new(None, &[secret.to_owned()]);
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
            written: 0,
            note: None,
        };
        let first = sessions
            .windowed(second_computer, Some((0, 0)), gap_empty, &scrubber)
            .expect("empty gap chunk answers");
        assert_eq!(first.stdout.next_cursor, 1);
        let follow = ProcessReply {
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
            crate::bot::commands::runs::Scrubbed::new(None, &[overlap_secret.to_owned()]);
        let fourth_computer = Id::new();
        let overlap_chunk_1 = ProcessReply {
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
}
