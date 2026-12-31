//! Process-local Bot state that must never enter the record projection.
//!
//! These values either belong to one process (short-lived Run credentials and
//! managed process sessions) or keep an at-most-once prompt marker for this
//! process. The record remains the authority for everything that must survive
//! a restart. The Space's own process-local state (its bound address, Workspace
//! roots, and reset marks) lives in `neha-space`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{Event, EventData, EventKind};
use rand::RngExt as _;

use neha_record::clock::Clock;
use neha_record::state::{BOT_TOKEN_TTL, BotToken, State};

/// The runtime state shared by commands, Run pumps, and background workers.
pub type SharedRuntime = Arc<Mutex<RuntimeEphemeralState>>;

/// The Bot values that are deliberately absent from `State` and snapshots.
pub struct RuntimeEphemeralState {
    /// The monotonic clock token lifetimes and managed-session TTLs read.
    clock: Arc<dyn Clock>,
    /// The Space identifier stamped on every Run token as its audience.
    space_id: String,
    /// Short-lived credentials a Bot's shell uses to reach this Space.
    pub bot_tokens: HashMap<String, BotToken>,
    /// Runs whose Hot resume note this process already put in a Model prompt.
    pub consumed_resume_notes: HashSet<Id>,
    /// The managed process sessions this process knows about.
    ///
    /// Sessions are never recorded: the record keeps what the Bot read, and a
    /// restart leaves the Computer's channel end to clean up what it started.
    pub process_sessions: Arc<crate::process_sessions::ProcessSessions>,
    /// Bounded LRU of frozen Compaction Window tool surfaces, keeping prompt
    /// catalogs and `tools[]` byte-identical across consecutive Runs.
    pub tool_windows: crate::run::ToolWindowCache,
}

/// A freshly minted Run token: the opaque secret a shell carries and the
/// binding the Space checks when it uses the token.
pub struct IssuedRunToken {
    /// The opaque secret issued for the shell's environment.
    pub token: String,
    /// The binding with its clock-derived expiry.
    pub binding: BotToken,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for RuntimeEphemeralState {
    fn default() -> Self {
        Self::with_clock(Arc::new(neha_record::clock::ManualClock::default()))
    }
}

impl RuntimeEphemeralState {
    /// Builds the process-local runtime reading `clock` for every lifetime it
    /// measures.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self::with_clock_and_space(clock, "local".to_owned())
    }

    /// Builds the process-local runtime reading `clock` and binding every
    /// issued token to `space_id`.
    #[must_use]
    pub fn with_clock_and_space(clock: Arc<dyn Clock>, space_id: String) -> Self {
        Self {
            clock: Arc::clone(&clock),
            space_id,
            bot_tokens: HashMap::new(),
            consumed_resume_notes: HashSet::new(),
            process_sessions: Arc::new(crate::process_sessions::ProcessSessions::with_clock(clock)),
            tool_windows: crate::run::ToolWindowCache::default(),
        }
    }

    /// Issues a token bound to one Run and its Chat.
    ///
    /// The binding's expiry is used as given; production mints go through
    /// [`Self::issue_run_token`], which stamps its deadline from the clock.
    pub fn issue_bot_token(&mut self, binding: BotToken) -> String {
        let mut bytes = [0_u8; 32];
        rand::rng().fill(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        self.bot_tokens
            .insert(token.clone(), BotToken { ..binding });
        token
    }

    /// Issues a token for one Run binding, expiring [`BOT_TOKEN_TTL`] after
    /// the runtime clock's current instant, only while the Hot projection
    /// still accepts its Run.
    ///
    /// The Hot check and the mint cannot be one atomic operation with a stop
    /// commit: they own different locks. A stop that lands between them is still
    /// safe because every token use repeats the Hot check before acting.
    ///
    /// This check observes Hot only after the projection apply. The existing
    /// COMMIT-to-apply window is not fenced here; strict commit fencing belongs
    /// to the separate p0-fence work.
    pub fn issue_run_token(
        &mut self,
        state: &State,
        bot: Id,
        chat: Id,
        run: Id,
        acting: Id,
        subagent: Option<Id>,
    ) -> Option<IssuedRunToken> {
        self.issue_run_token_for(state, bot, chat, run, acting, subagent, BOT_TOKEN_TTL)
    }

    /// Issues a token for one Run binding with an explicit lifetime measured
    /// from the runtime clock.
    ///
    /// A handoff token uses its own short lifetime; the Hot check is the same.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_run_token_for(
        &mut self,
        state: &State,
        bot: Id,
        chat: Id,
        run: Id,
        acting: Id,
        subagent: Option<Id>,
        lifetime: Duration,
    ) -> Option<IssuedRunToken> {
        let now = self.clock.monotonic_now();
        self.mint_run_token(
            state,
            bot,
            chat,
            run,
            acting,
            subagent,
            now + lifetime,
            None,
        )
    }

    /// Issues a token for one Run binding with an explicit sliding lifetime and
    /// a hard expiry ceiling measured from the runtime clock.
    ///
    /// A bounded token never outlives `hard_lifetime`, no matter how many times
    /// [`Self::bot_token`] renews its sliding deadline.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_run_token_bounded(
        &mut self,
        state: &State,
        bot: Id,
        chat: Id,
        run: Id,
        acting: Id,
        subagent: Option<Id>,
        lifetime: Duration,
        hard_lifetime: Duration,
    ) -> Option<IssuedRunToken> {
        let now = self.clock.monotonic_now();
        self.mint_run_token(
            state,
            bot,
            chat,
            run,
            acting,
            subagent,
            now + lifetime,
            Some(now + hard_lifetime),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn mint_run_token(
        &mut self,
        state: &State,
        bot: Id,
        chat: Id,
        run: Id,
        acting: Id,
        subagent: Option<Id>,
        expires: std::time::Instant,
        hard_expires: Option<std::time::Instant>,
    ) -> Option<IssuedRunToken> {
        let binding = BotToken {
            bot,
            chat,
            run,
            acting,
            subagent,
            space_id: self.space_id.clone(),
            hard_expires,
            expires,
        };
        if !Self::hot_binding_is_live(state, &binding) {
            return None;
        }
        let token = self.issue_bot_token(binding.clone());
        Some(IssuedRunToken { token, binding })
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
    pub fn bot_token(&mut self, state: &State, token: &str) -> Option<BotToken> {
        let now = self.clock.monotonic_now();
        let expired = self.bot_tokens.get(token).is_none_or(|entry| {
            entry.expires <= now || entry.hard_expires.is_some_and(|hard| hard <= now)
        });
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
        entry.expires = match entry.hard_expires {
            Some(hard) => (now + BOT_TOKEN_TTL).min(hard),
            None => now + BOT_TOKEN_TTL,
        };
        Some(entry.clone())
    }

    /// Returns whether a token still names an active Bot and Run in Hot state.
    pub fn token_is_live(&self, state: &State, token: &BotToken) -> bool {
        let now = self.clock.monotonic_now();
        let live = self.bot_tokens.values().any(|live| {
            live.bot == token.bot
                && live.chat == token.chat
                && live.run == token.run
                && live.acting == token.acting
                && live.subagent == token.subagent
                && live.space_id == token.space_id
                && live.hard_expires == token.hard_expires
                && live.expires > now
                && live.hard_expires.is_none_or(|hard| hard > now)
        });
        live && Self::hot_binding_is_live(state, token)
    }

    /// Returns one Hot resume note once per process.
    ///
    /// The note stays in Hot state so a restart can rebuild it from the record.
    /// If the process stops after consuming it but before recording a newer
    /// event, the next process may read it again: this marker deliberately
    /// provides at-most-once delivery only within one process.
    pub fn take_resume_note(&mut self, state: &State, run: Id) -> Option<String> {
        if self.consumed_resume_notes.contains(&run) {
            return None;
        }
        let note = state.resume_notes.get(&run)?.clone();
        self.consumed_resume_notes.insert(run);
        Some(note)
    }

    /// Applies the process-local consequences of committed record events.
    pub fn observe_events(&mut self, events: &[Event]) {
        for event in events {
            match event.kind {
                EventKind::BotDeleted => {
                    if let Ok(EventData::BotDeleted(data)) = event.kind.decode(&event.data) {
                        self.bot_tokens.retain(|_, token| token.bot != data.bot);
                        self.tool_windows.remove_bot(data.bot);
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
    use std::time::{Duration, Instant};

    use neha::record::{Author, EventKind, KIND_VERSION};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha_record::clock::ManualClock;
    use serde_json::json;

    use super::*;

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

    fn active_state() -> (neha_record::state::ReplayState, BotToken) {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let mut state = neha_record::state::ReplayState::default();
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
            space_id: "local".to_owned(),
            hard_expires: None,
            expires: Instant::now() + BOT_TOKEN_TTL,
        };
        (state, binding)
    }

    fn finish(state: &mut neha_record::state::ReplayState, binding: &BotToken) -> Event {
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
        let clock = Arc::new(ManualClock::default());
        let mut runtime = RuntimeEphemeralState::with_clock(clock.clone());
        let issued = runtime
            .issue_run_token(
                &state,
                binding.bot,
                binding.chat,
                binding.run,
                binding.acting,
                binding.subagent,
            )
            .expect("a live Run mints a token");

        let before = issued.binding.expires;
        assert_eq!(before, clock.monotonic_now() + BOT_TOKEN_TTL);
        assert_eq!(runtime.bot_tokens[&issued.token].expires, before);

        // A use refreshes the deadline from the runtime clock.
        clock.advance(Duration::from_secs(60));
        let used = runtime.bot_token(&state, &issued.token).unwrap();
        assert_eq!(used.run, binding.run);
        let after = runtime.bot_tokens[&issued.token].expires;
        assert!(after > before);
        assert_eq!(after, clock.monotonic_now() + BOT_TOKEN_TTL);
        assert_eq!(used.expires, after);

        // A full idle lifetime expires the token and drops it.
        clock.advance(BOT_TOKEN_TTL);
        assert!(runtime.bot_token(&state, &issued.token).is_none());
        assert!(!runtime.bot_tokens.contains_key(&issued.token));
        assert!(runtime.bot_token(&state, "unknown").is_none());
    }

    #[test]
    fn a_handoff_token_uses_its_own_lifetime_on_the_runtime_clock() {
        let (state, binding) = active_state();
        let clock = Arc::new(ManualClock::default());
        let mut runtime = RuntimeEphemeralState::with_clock(clock.clone());
        let issued = runtime
            .issue_run_token_for(
                &state,
                binding.bot,
                binding.chat,
                binding.run,
                binding.acting,
                None,
                Duration::from_secs(60),
            )
            .expect("a live Run mints a handoff token");
        assert_eq!(
            issued.binding.expires,
            clock.monotonic_now() + Duration::from_secs(60)
        );
        assert!(runtime.token_is_live(&state, &issued.binding));
        clock.advance(Duration::from_secs(60));
        assert!(!runtime.token_is_live(&state, &issued.binding));
    }

    #[test]
    fn a_bounded_token_caps_sliding_renewal_at_its_hard_expiry() {
        let (state, binding) = active_state();
        let clock = Arc::new(ManualClock::default());
        let mut runtime =
            RuntimeEphemeralState::with_clock_and_space(clock.clone(), "space-a".to_owned());
        let issued = runtime
            .issue_run_token_bounded(
                &state,
                binding.bot,
                binding.chat,
                binding.run,
                binding.acting,
                None,
                Duration::from_secs(600),
                Duration::from_secs(300),
            )
            .expect("a live Run mints a bounded token");
        assert_eq!(issued.binding.space_id, "space-a");
        assert_eq!(
            issued.binding.hard_expires,
            Some(clock.monotonic_now() + Duration::from_secs(300))
        );
        let hard = issued.binding.hard_expires.expect("a hard expiry");
        assert!(runtime.token_is_live(&state, &issued.binding));

        // Repeated use renews the sliding deadline only up to the hard cap.
        for _ in 0..4 {
            clock.advance(Duration::from_secs(50));
            let used = runtime.bot_token(&state, &issued.token).unwrap();
            assert!(used.expires <= hard);
            assert_eq!(runtime.bot_tokens[&issued.token].expires, hard);
        }
        clock.advance(Duration::from_secs(100));
        assert!(runtime.bot_token(&state, &issued.token).is_none());
        assert!(!runtime.bot_tokens.contains_key(&issued.token));
        assert!(!runtime.token_is_live(&state, &issued.binding));
    }

    #[test]
    fn a_token_liveness_check_binds_the_space_audience() {
        let (state, binding) = active_state();
        let clock = Arc::new(ManualClock::default());
        let mut runtime = RuntimeEphemeralState::with_clock_and_space(clock, "space-a".to_owned());
        let issued = runtime
            .issue_run_token(
                &state,
                binding.bot,
                binding.chat,
                binding.run,
                binding.acting,
                binding.subagent,
            )
            .unwrap();
        assert_eq!(issued.binding.space_id, "space-a");
        assert!(issued.binding.hard_expires.is_none());
        assert!(runtime.token_is_live(&state, &issued.binding));
        let mut foreign = issued.binding.clone();
        foreign.space_id = "space-b".to_owned();
        assert!(!runtime.token_is_live(&state, &foreign));
    }

    #[test]
    fn a_token_minted_across_a_stop_commit_is_rejected_by_the_hot_recheck() {
        let (mut state, binding) = active_state();
        let mut runtime = RuntimeEphemeralState::default();
        let issued = runtime
            .issue_run_token(
                &state,
                binding.bot,
                binding.chat,
                binding.run,
                binding.acting,
                binding.subagent,
            )
            .unwrap();
        let finished = finish(&mut state, &binding);

        // The stop committed and changed Hot after the mint. Even before the
        // best-effort observer purges the entry, no request may use it.
        assert!(runtime.bot_tokens.contains_key(&issued.token));
        assert!(!runtime.token_is_live(&state, &issued.binding));
        assert!(
            runtime
                .issue_run_token(
                    &state,
                    binding.bot,
                    binding.chat,
                    binding.run,
                    binding.acting,
                    binding.subagent,
                )
                .is_none()
        );
        runtime.observe_events(&[finished]);
        assert!(runtime.bot_tokens.is_empty());
    }

    #[test]
    fn a_deleted_bot_purges_and_rejects_its_tokens() {
        let (mut state, binding) = active_state();
        let mut runtime = RuntimeEphemeralState::default();
        let issued = runtime
            .issue_run_token(
                &state,
                binding.bot,
                binding.chat,
                binding.run,
                binding.acting,
                binding.subagent,
            )
            .unwrap();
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
        assert!(!runtime.token_is_live(&state, &issued.binding));
        assert!(runtime.bot_token(&state, &issued.token).is_none());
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
    fn resumed_event_replaces_resume_note() {
        let run = Id::new();
        let bot = Id::new();
        let mut state = neha_record::state::State::default();
        state.resume_notes.insert(run, "old".to_owned());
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
                "reason": "control_request_declined",
                "instruction": "new sentence",
            }),
        };
        let mut runtime = RuntimeEphemeralState::default();
        assert_eq!(
            runtime.take_resume_note(&state, run),
            Some("old".to_owned())
        );
        runtime.observe_events(&[event]);
        state.resume_notes.insert(run, "new sentence".to_owned());
        assert_eq!(
            runtime.take_resume_note(&state, run),
            Some("new sentence".to_owned())
        );
        assert_eq!(runtime.take_resume_note(&state, run), None);
    }
}
