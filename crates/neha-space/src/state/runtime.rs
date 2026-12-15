//! Process-local state that must never enter the record projection.
//!
//! These values either belong to one process (the bound address and short-lived
//! credentials), describe an in-flight side effect (a Workspace reset), or keep
//! an at-most-once prompt marker for this process. The record remains the
//! authority for everything that must survive a restart.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{Event, EventData, EventKind};
use rand::RngExt as _;

use super::{BOT_TOKEN_TTL, BotToken, State};

/// The runtime state shared by commands, Run pumps, and background workers.
pub(crate) type SharedRuntime = Arc<Mutex<RuntimeEphemeralState>>;

/// Maximum number of recent local definite-failure reset command ids kept per
/// Space so an immediate same-id retry skips remote takeover grace without
/// unbounded memory growth.
const MAX_FAILED_RESET_COMMANDS: usize = 256;

/// The Space values that are deliberately absent from `State` and snapshots.
#[derive(Default)]
pub(crate) struct RuntimeEphemeralState {
    /// The address this Space answers at, once it is bound.
    pub(crate) url: Option<String>,
    /// Short-lived credentials a Bot's shell uses to reach this Space.
    pub(crate) bot_tokens: HashMap<String, BotToken>,
    /// Hosted Computers whose Workspaces are being reset.
    pub(crate) resetting_computers: HashSet<Id>,
    /// Hosted Computers whose reset outcome is still unknown to this process.
    ///
    /// A Supervisor request may still be clearing the Workspace after the
    /// original command already answered. The reset mark alone keeps Runs out;
    /// this marker additionally tells a same-id retry that the recorded row's
    /// NULL result is an in-doubt outcome, not a failed attempt it may take
    /// over. It is process-local with the mark it qualifies and is cleared
    /// when the worker manager resolves the outcome.
    pub(crate) unknown_resets: HashSet<Id>,
    /// Process-local owners of unsettled reset command ids for this Space.
    ///
    /// Scoped per Space so one tenant's in-flight reset can never block or
    /// observe another Space that happens to use the same command id.
    pub(crate) reset_claims: HashMap<Id, Arc<tokio::sync::Notify>>,
    /// Reset command ids that failed definitively in this Space process.
    ///
    /// A same-id retry of one of these commands knows no remote replica owns
    /// the unsettled row and skips the remote takeover grace sleep.
    pub(crate) failed_reset_commands: VecDeque<Id>,
    /// Runs whose Hot resume note this process already put in a Model prompt.
    pub(crate) consumed_resume_notes: HashSet<Id>,
    /// The authoritative Hosted Workspace roots for this process.
    pub(crate) hosted_workspaces: HashMap<Id, PathBuf>,
    /// The managed process sessions this process knows about.
    ///
    /// Sessions are never recorded: the record keeps what the Bot read, and a
    /// restart leaves the Computer's channel end to clean up what it started.
    pub(crate) process_sessions: Arc<crate::bot::process_sessions::ProcessSessions>,
}

impl RuntimeEphemeralState {
    /// Returns a Hosted Computer's process-local Workspace root.
    pub(crate) fn hosted_workspace(&self, computer: Id) -> Option<&PathBuf> {
        self.hosted_workspaces.get(&computer)
    }

    /// Records the authoritative Workspace root for a Hosted Computer.
    pub(crate) fn insert_hosted_workspace(&mut self, computer: Id, workspace: PathBuf) {
        self.hosted_workspaces.insert(computer, workspace);
    }

    /// Forgets a Hosted Computer's process-local Workspace root.
    pub(crate) fn remove_hosted_workspace(&mut self, computer: Id) {
        self.hosted_workspaces.remove(&computer);
    }

    /// Returns whether a Hosted Computer's Workspace is being reset.
    pub(crate) fn is_resetting(&self, computer: Id) -> bool {
        self.resetting_computers.contains(&computer)
    }

    /// Returns whether a Hosted Computer's reset outcome is still unknown.
    pub(crate) fn is_unknown_reset(&self, computer: Id) -> bool {
        self.unknown_resets.contains(&computer)
    }

    /// Marks a Hosted Computer's reset as started with an unknown outcome.
    ///
    /// Only records the doubt while this Computer still holds its reset mark:
    /// a late cancellation cleanup cannot poison `unknown_resets` after
    /// recovery already cleared the mark.
    ///
    /// The mark stays until the worker manager learns whether the Supervisor
    /// finished, so a retry cannot take the unconfirmed command row over and
    /// clear the Workspace a second time.
    pub(crate) fn mark_unknown_reset(&mut self, computer: Id) {
        if self.resetting_computers.contains(&computer) {
            self.unknown_resets.insert(computer);
        }
    }

    /// Records that a claimed reset command failed definitively in this Space
    /// process so a same-id retry skips waiting for a remote owner.
    pub(crate) fn mark_reset_failed(&mut self, command: Id) {
        if self.failed_reset_commands.contains(&command) {
            return;
        }
        if self.failed_reset_commands.len() >= MAX_FAILED_RESET_COMMANDS {
            self.failed_reset_commands.pop_front();
        }
        self.failed_reset_commands.push_back(command);
    }

    /// Consumes the local definite-failure marker for one reset command id.
    pub(crate) fn take_reset_failed(&mut self, command: Id) -> bool {
        let Some(pos) = self
            .failed_reset_commands
            .iter()
            .position(|&existing| existing == command)
        else {
            return false;
        };
        self.failed_reset_commands.remove(pos);
        true
    }

    /// Marks a Hosted Computer's Workspace as being reset.
    pub(crate) fn begin_reset(&mut self, computer: Id) {
        self.resetting_computers.insert(computer);
    }

    /// Clears the reset mark once the Workspace is ready again.
    ///
    /// Clearing the mark also clears the unknown-outcome marker: every path
    /// that ends a reset ends its doubt, whether the manager confirmed the
    /// Supervisor's result or a definite failure released the Computer. The
    /// command row itself is settled separately when the Space knows the
    /// answer; a released mark without a settled row is exactly the retryable
    /// state a replay may take over.
    pub(crate) fn end_reset(&mut self, computer: Id) {
        self.resetting_computers.remove(&computer);
        self.unknown_resets.remove(&computer);
    }

    /// Issues a token bound to one Run and its Chat.
    pub(crate) fn issue_bot_token(&mut self, binding: BotToken) -> String {
        let mut bytes = [0_u8; 32];
        rand::rng().fill(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        self.bot_tokens
            .insert(token.clone(), BotToken { ..binding });
        token
    }

    /// Issues a token only while the Hot projection still accepts its Run.
    ///
    /// The Hot check and the mint cannot be one atomic operation with a stop
    /// commit: they own different locks. A stop that lands between them is still
    /// safe because every token use repeats the Hot check before acting.
    ///
    /// This check observes Hot only after the projection apply. The existing
    /// COMMIT-to-apply window is not fenced here; strict commit fencing belongs
    /// to the separate p0-fence work.
    pub(crate) fn issue_run_token(&mut self, state: &State, binding: BotToken) -> Option<String> {
        if !Self::hot_binding_is_live(state, &binding) {
            return None;
        }
        Some(self.issue_bot_token(binding))
    }

    /// Checks the Hot Bot/Run binding without scanning the token table.
    fn hot_binding_is_live(state: &State, token: &BotToken) -> bool {
        state.bots.contains_key(&token.bot)
            && state.run_accepts_actions(token.run)
            && state.runs.get(&token.run).is_some_and(|run| {
                run.bot == token.bot
                    && run.chat == token.chat
                    && run.acting == token.acting
                    && run.subagent == token.subagent
            })
    }

    /// Returns a token binding after checking its lifetime and Hot authority.
    pub(crate) fn bot_token(&mut self, state: &State, token: &str) -> Option<BotToken> {
        let now = Instant::now();
        let expired = self
            .bot_tokens
            .get(token)
            .is_none_or(|entry| entry.expires <= now);
        if expired {
            self.bot_tokens.remove(token);
            return None;
        }
        if !Self::hot_binding_is_live(state, &self.bot_tokens[token]) {
            self.bot_tokens.remove(token);
            return None;
        }
        let entry = self
            .bot_tokens
            .get_mut(token)
            .expect("the token was just found");
        entry.expires = now + BOT_TOKEN_TTL;
        Some(entry.clone())
    }

    /// Returns whether a token still names an active Bot and Run in Hot state.
    pub(crate) fn token_is_live(&self, state: &State, token: &BotToken) -> bool {
        let now = Instant::now();
        let live = self.bot_tokens.values().any(|live| {
            live.bot == token.bot
                && live.chat == token.chat
                && live.run == token.run
                && live.acting == token.acting
                && live.subagent == token.subagent
                && live.expires > now
        });
        live && Self::hot_binding_is_live(state, token)
    }

    /// Returns one Hot resume note once per process.
    ///
    /// The note stays in Hot state so a restart can rebuild it from the record.
    /// If the process stops after consuming it but before recording a newer
    /// event, the next process may read it again: this marker deliberately
    /// provides at-most-once delivery only within one process.
    pub(crate) fn take_resume_note(&mut self, state: &State, run: Id) -> Option<String> {
        if self.consumed_resume_notes.contains(&run) {
            return None;
        }
        let note = state.resume_notes.get(&run)?.clone();
        self.consumed_resume_notes.insert(run);
        Some(note)
    }

    /// Applies the process-local consequences of committed record events.
    pub(crate) fn observe_events(&mut self, events: &[Event]) {
        for event in events {
            match event.kind {
                EventKind::BotDeleted => {
                    if let Ok(EventData::BotDeleted(data)) = event.kind.decode(&event.data) {
                        self.bot_tokens.retain(|_, token| token.bot != data.bot);
                    }
                }
                EventKind::RunFinished => {
                    if let Ok(EventData::RunFinished(data)) = event.kind.decode(&event.data) {
                        self.bot_tokens.retain(|_, token| token.run != data.run);
                        self.consumed_resume_notes.remove(&data.run);
                    }
                }
                EventKind::RunResumed => {
                    if let Ok(EventData::RunResumed(data)) = event.kind.decode(&event.data) {
                        // A later wait/resume replaces the Hot note, so this
                        // process may consume the new sentence once.
                        self.consumed_resume_notes.remove(&data.run);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, EventKind, KIND_VERSION};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use serde_json::json;

    use super::*;
    use crate::store::Projection as _;

    fn event(
        kind: EventKind,
        author: Author,
        acting: Option<Id>,
        data: serde_json::Value,
        seq: i64,
    ) -> Event {
        Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind,
            version: KIND_VERSION,
            at: Timestamp::from_microseconds(0).unwrap(),
            author,
            acting,
            command: Some(Id::new()),
            data,
        }
    }

    fn active_state() -> (State, BotToken) {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(owner),
                None,
                json!({"display_name": "Ada", "is_admin": true}),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                None,
                json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/old/recorded/path"}),
                2,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                None,
                json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                3,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                json!({"chat": chat, "owner": owner, "bot": bot}),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::RunQueued,
                Author::Bot(bot),
                Some(owner),
                json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
                5,
            ))
            .unwrap();
        let binding = BotToken {
            subagent: None,
            bot,
            chat,
            run,
            acting: owner,
            expires: Instant::now() + BOT_TOKEN_TTL,
        };
        (state, binding)
    }

    fn finish(state: &mut State, binding: &BotToken) -> Event {
        let event = event(
            EventKind::RunFinished,
            Author::Bot(binding.bot),
            Some(binding.acting),
            json!({"run": binding.run, "status": "cancelled"}),
            6,
        );
        state.apply(&event).unwrap();
        event
    }

    #[test]
    fn a_run_token_lapses_only_after_an_hour_of_silence() {
        let (state, binding) = active_state();
        let mut runtime = RuntimeEphemeralState::default();
        let token = runtime.issue_run_token(&state, binding.clone()).unwrap();

        let before = runtime.bot_tokens[&token].expires;
        let earliest = Instant::now();
        let used = runtime.bot_token(&state, &token).unwrap();
        let latest = Instant::now();
        assert_eq!(used.run, binding.run);
        let after = runtime.bot_tokens[&token].expires;
        assert!(after > before);
        assert_eq!(used.expires, after);
        assert!(earliest + BOT_TOKEN_TTL <= after && after <= latest + BOT_TOKEN_TTL);

        runtime.bot_tokens.get_mut(&token).unwrap().expires = Instant::now();
        assert!(runtime.bot_token(&state, &token).is_none());
        assert!(!runtime.bot_tokens.contains_key(&token));
        assert!(runtime.bot_token(&state, "unknown").is_none());
    }

    #[test]
    fn a_token_minted_across_a_stop_commit_is_rejected_by_the_hot_recheck() {
        let (mut state, binding) = active_state();
        let mut runtime = RuntimeEphemeralState::default();
        let token = runtime.issue_run_token(&state, binding.clone()).unwrap();
        let finished = finish(&mut state, &binding);

        // The stop committed and changed Hot after the mint. Even before the
        // best-effort observer purges the entry, no request may use it.
        assert!(runtime.bot_tokens.contains_key(&token));
        assert!(!runtime.token_is_live(&state, &binding));
        assert!(runtime.issue_run_token(&state, binding.clone()).is_none());
        runtime.observe_events(&[finished]);
        assert!(runtime.bot_tokens.is_empty());
    }

    #[test]
    fn a_deleted_bot_purges_and_rejects_its_tokens() {
        let (mut state, binding) = active_state();
        let mut runtime = RuntimeEphemeralState::default();
        let token = runtime.issue_run_token(&state, binding.clone()).unwrap();
        finish(&mut state, &binding);
        let deleted = event(
            EventKind::BotDeleted,
            Author::User(binding.acting),
            None,
            json!({"bot": binding.bot, "deleted_by": binding.acting, "groups": []}),
            7,
        );
        state.apply(&deleted).unwrap();
        runtime.observe_events(&[deleted]);

        assert!(runtime.bot_tokens.is_empty());
        assert!(!runtime.token_is_live(&state, &binding));
        assert!(runtime.bot_token(&state, &token).is_none());
    }

    #[test]
    fn a_resume_note_is_consumed_once_per_process_and_finish_clears_it() {
        let (mut state, binding) = active_state();
        state.resume_notes.insert(binding.run, "resume".to_owned());
        let mut runtime = RuntimeEphemeralState::default();

        assert_eq!(
            runtime.take_resume_note(&state, binding.run),
            Some("resume".to_owned())
        );
        assert_eq!(runtime.take_resume_note(&state, binding.run), None);
        assert_eq!(state.resume_note(binding.run), Some("resume"));

        // A process restart loses only the marker. Until a newer event clears
        // the Hot note, the rebuilt note may be delivered again.
        let mut restarted = RuntimeEphemeralState::default();
        assert_eq!(
            restarted.take_resume_note(&state, binding.run),
            Some("resume".to_owned())
        );

        let finished = finish(&mut state, &binding);
        runtime.observe_events(&[finished]);
        assert!(state.resume_note(binding.run).is_none());
        assert!(!runtime.consumed_resume_notes.contains(&binding.run));
    }

    #[test]
    fn reset_marks_are_process_local_and_idempotent() {
        let computer = Id::new();
        let mut runtime = RuntimeEphemeralState::default();
        // Marking unknown without an active reset mark must be a no-op so a
        // late cancellation cannot permanently poison `unknown_resets`.
        runtime.mark_unknown_reset(computer);
        assert!(!runtime.is_unknown_reset(computer));

        runtime.begin_reset(computer);
        runtime.begin_reset(computer);
        assert!(runtime.is_resetting(computer));
        assert!(!runtime.is_unknown_reset(computer));
        runtime.mark_unknown_reset(computer);
        assert!(runtime.is_unknown_reset(computer));
        assert!(
            runtime.is_resetting(computer),
            "an unknown outcome keeps the reset mark held"
        );
        runtime.end_reset(computer);
        runtime.end_reset(computer);
        assert!(!runtime.is_resetting(computer));
        assert!(!runtime.is_unknown_reset(computer));

        runtime.mark_unknown_reset(computer);
        assert!(
            !runtime.is_unknown_reset(computer),
            "marking unknown after end_reset must not poison the Computer"
        );

        let command = Id::new();
        assert!(!runtime.take_reset_failed(command));
        runtime.mark_reset_failed(command);
        assert!(runtime.take_reset_failed(command));
        assert!(!runtime.take_reset_failed(command));
    }
    #[test]
    fn resumed_event_replaces_resume_note() {
        let run = Id::new();
        let bot = Id::new();
        let mut state = crate::state::State::default();
        crate::state::push_resume_note_for_test(&mut state, run, "old".to_owned());
        let event = Event {
            seq: neha::seq::Seq::from_i64(1).unwrap(),
            kind: EventKind::RunResumed,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::from_microseconds(0).unwrap(),
            author: neha::record::Author::Bot(bot),
            acting: None,
            command: None,
            data: serde_json::json!({
                "run": run,
                "reason": "takeover_declined",
                "instruction": "new sentence",
            }),
        };
        let mut runtime = RuntimeEphemeralState::default();
        assert_eq!(
            runtime.take_resume_note(&state, run),
            Some("old".to_owned())
        );
        runtime.observe_events(&[event]);
        crate::state::push_resume_note_for_test(&mut state, run, "new sentence".to_owned());
        assert_eq!(
            runtime.take_resume_note(&state, run),
            Some("new sentence".to_owned())
        );
        assert_eq!(runtime.take_resume_note(&state, run), None);
    }
}
