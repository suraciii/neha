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

use std::collections::{BTreeSet, HashMap};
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
/// whole: a secret match that crosses the requested end stops the prefix
/// before its own first byte, so no read ever answers half a secret.
pub(crate) trait PrefixScrubber {
    /// Returns the scrubbed prefix and how many raw bytes it covers.
    fn scrub_prefix(&self, raw: &str, limit: usize) -> (String, usize);

    /// Returns how many trailing raw bytes could still become a match.
    ///
    /// A managed session answers output while it is still being written, so
    /// the bytes that could start a secret must wait for its rest. Zero means
    /// no suffix of the raw output is a prefix of any value this scrubber
    /// matches.
    fn partial_suffix_len(&self, raw: &str) -> usize;
}

/// How much raw output one session keeps before its withheld tail is answered.
const MAX_WITHHELD_BYTES: usize = 512 * 1024;

/// One session's un-answered output and the cursors on both sides.
#[derive(Default)]
struct Window {
    /// Raw output the Computer sent that the Model has not been answered.
    raw: String,
    /// The Computer's cursor for the next request.
    computer: u64,
    /// The raw-stream cursor the Model was last told.
    model: u64,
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
    run: Id,
    active: bool,
    /// The redaction rules the session started under.
    secrets: Arc<LaunchSecrets>,
}

/// The managed sessions one Space process knows about.
#[derive(Default)]
pub(crate) struct ProcessSessions {
    /// Sessions a Run started, by the Computer's own session id.
    sessions: Mutex<HashMap<String, Entry>>,
    /// Every Computer a Run started a session on.
    runs: Mutex<HashMap<Id, BTreeSet<Id>>>,
    /// The withheld output tail per session and stream.
    windows: Mutex<HashMap<(Id, String, Stream), Window>>,
    /// The managers of Computers this process runs itself.
    managers: Mutex<HashMap<Id, Arc<ProcessManager>>>,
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
            // The session id names the Computer, so two in-process Computers
            // never answer to the same id.
            Arc::new(ProcessManager::with_scope(format!("{computer}-local")))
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
    pub(crate) fn opened(&self, computer: Id, run: Id, session: &str, secrets: Arc<LaunchSecrets>) {
        self.sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                session.to_owned(),
                Entry {
                    computer,
                    run,
                    active: true,
                    secrets,
                },
            );
        self.runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(run)
            .or_default()
            .insert(computer);
    }

    /// Records that one Run is about to start a session on one Computer.
    ///
    /// The Run is registered before its `ProcessStart` leaves, so a start
    /// whose answer never arrives still leaves the Computer named at the Run's
    /// end. The notice then ends every session the Computer holds for that
    /// `(bot, run)`, even one the Space never learned a session id for.
    pub(crate) fn opening(&self, computer: Id, run: Id) {
        self.runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(run)
            .or_default()
            .insert(computer);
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
    pub(crate) fn ended(&self, computer: Id, session: &str) {
        if let Some(entry) = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_mut(session)
            && entry.computer == computer
        {
            entry.active = false;
        }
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

    /// Returns the Runs that still hold a session record.
    pub(crate) fn known_runs(&self) -> Vec<Id> {
        self.runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .keys()
            .copied()
            .collect()
    }

    /// Marks every session of one Computer as ended after its channel closed.
    ///
    /// The Computer ends every session it started when its channel ends, so
    /// none of them may keep the Computer active any more. The read windows
    /// stay: a read that arrives before the Run's end answers the Computer's
    /// own refusal rather than pretending the session never existed.
    pub(crate) fn disconnected(&self, computer: Id) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for entry in sessions.values_mut() {
            if entry.computer == computer {
                entry.active = false;
            }
        }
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
            }
            window.computer = chunk.next_cursor;
            window.raw.push_str(&chunk.text);
            if window.raw.len() > MAX_WITHHELD_BYTES {
                // A session whose reader stops asking must not grow the
                // Space's memory without bound: keep the newest tail.
                let cut = window.raw.len() - MAX_WITHHELD_BYTES;
                let cut = floor_char_boundary(&window.raw, cut);
                window.raw.drain(..cut);
                window.model += cut as u64;
            }
            // A stream withholds only the suffix that could still grow into a
            // match; a short prompt is answered at once. Only the Computer's
            // end marker proves no more output can arrive: an ended process
            // may still have pages unread, and flushing those early would let
            // a secret escape in halves.
            let withheld = if chunk.at_end {
                0
            } else {
                scrubber.partial_suffix_len(&window.raw)
            };
            let available = window.raw.len().saturating_sub(withheld);
            let limit = available.min(budget);
            let limit = floor_char_boundary(&window.raw, limit);
            let (text, covered) = scrubber.scrub_prefix(&window.raw, limit);
            window.raw.drain(..covered);
            let start = window.model;
            window.model += covered as u64;
            budget = budget.saturating_sub(text.len());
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
            computers.extend(known);
        }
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
fn floor_char_boundary(text: &str, limit: usize) -> usize {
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
        let mut sweep = tokio::time::interval(std::time::Duration::from_secs(30));
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
                _ = sweep.tick() => sweep_finished(&plane),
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
                    Err(broadcast::error::RecvError::Lagged(_)) => sweep_finished(&plane),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    })
}

/// Ends the sessions of every Run the record no longer calls active.
fn sweep_finished(plane: &CommandPlane) {
    let runs = plane.process_sessions().known_runs();
    let Ok(state) = plane.state.read() else {
        return;
    };
    for run in runs {
        let Some(view) = state.runs.get(&run) else {
            continue;
        };
        if view.status.is_active() {
            continue;
        }
        let bot = view.bot;
        drop(state);
        end_run(plane, bot, run);
        return;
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
        sessions.opened(first, run, "process-1", no_secrets());
        sessions.opened(first, run, "process-2", no_secrets());
        sessions.opened(second, run, "process-3", no_secrets());
        sessions.opened(first, other, "process-4", no_secrets());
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

    /// A channel that ends ends every session it started, so none of them may
    /// keep its Computer active any more. A read window stays until the Run's
    /// end answers the Computer's own refusal.
    #[test]
    fn a_disconnected_computer_ends_its_active_sessions() {
        let sessions = ProcessSessions::default();
        let run = Id::new();
        let first = Id::new();
        let second = Id::new();
        sessions.opened(first, run, "computer-a-1", no_secrets());
        sessions.opened(second, run, "computer-b-1", no_secrets());
        assert_eq!(sessions.active(first), 1);
        sessions.disconnected(first);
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

    #[test]
    fn an_ended_session_stops_counting_while_its_window_stays_readable() {
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let run = Id::new();
        sessions.opened(computer, run, "process-1", no_secrets());
        assert_eq!(sessions.active(computer), 1);
        sessions.ended(computer, "process-1");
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
}
