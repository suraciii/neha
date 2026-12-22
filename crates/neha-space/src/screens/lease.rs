//! Run-level screen leases for concurrent Runs.
//!
//! A screen is a single interactive desktop surface:
//! - A Hosted Computer gives each Bot its own desktop, so its Run lease is
//!   scoped to `(computer, bot)`.
//! - A Local Computer exposes one physical display shared across every Bot on
//!   that machine, so its Run lease is scoped to `computer` alone.
//!
//! A Run acquires its screen lease on its first screen action; re-acquiring by
//! the same Run is idempotent, and the lease is released when the Run ends,
//! fails, or is cancelled. Contention is non-blocking: another Run requesting
//! the screen receives a clear refusal naming the holding Run and Conversation
//! so it can retry later or continue with non-screen tools.
//!
//! User takeover (`super::control`) always takes precedence over Run leases:
//! claiming User control never checks Run leases, and User control pauses or
//! refuses screen actions before a Run lease can dispatch them.

use std::fmt;

use neha::id::Id;
use neha_record::state::State;

use crate::screens::Screens;

/// The screen unit one Run-level screen lease covers.
///
/// Mirrors [`neha_record::state::StateAccess::screen_key`]: Hosted Computers
/// isolate screens per Bot, while Local Computers share one screen across all
/// Bots on the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScreenLeaseKey {
    /// One Bot's exclusive desktop on a Hosted Computer.
    Exclusive {
        /// The Computer hosting the screen.
        computer: Id,
        /// The Bot whose screen is leased.
        bot: Id,
    },
    /// The single shared physical display of a Local Computer.
    Shared {
        /// The Local Computer.
        computer: Id,
    },
}

impl ScreenLeaseKey {
    /// Builds the canonical lease key from `StateAccess::screen_key`.
    #[must_use]
    pub fn from_screen_key((computer, bot): (Id, Option<Id>)) -> Self {
        match bot {
            Some(bot) => Self::Exclusive { computer, bot },
            None => Self::Shared { computer },
        }
    }

    /// The Computer this screen belongs to.
    #[must_use]
    pub fn computer(self) -> Id {
        match self {
            Self::Exclusive { computer, .. } | Self::Shared { computer } => computer,
        }
    }

    /// The Bot this screen is scoped to, when the screen is exclusive per Bot.
    #[must_use]
    pub fn bot(self) -> Option<Id> {
        match self {
            Self::Exclusive { bot, .. } => Some(bot),
            Self::Shared { .. } => None,
        }
    }
}

/// The active Run holding one Run-level screen lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenLeaseHolder {
    /// The Run that holds the lease.
    pub run: Id,
    /// The Bot executing the holding Run.
    pub bot: Id,
    /// The Conversation (Chat, Group, or Board) of the holding Run.
    pub chat: Id,
}

/// Why a screen action could not acquire a Run-level screen lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenLeaseBusy {
    /// The screen unit currently leased.
    pub key: ScreenLeaseKey,
    /// The active Run holding the lease.
    pub holder: ScreenLeaseHolder,
    /// Readable label for the holding Run's Conversation, redacted when the
    /// requesting User cannot read a foreign private Conversation.
    pub conversation: String,
    /// Whether the requesting User may see the holding Run's identity.
    pub visible_holder: bool,
    /// Name of the holding Bot when another Bot holds a shared Local screen
    /// and the requesting User may see it.
    pub holder_bot_name: Option<String>,
}

impl fmt::Display for ScreenLeaseBusy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.visible_holder {
            if let Some(bot_name) = &self.holder_bot_name {
                write!(
                    f,
                    "the screen is currently in use by Bot \"{bot_name}\" (Run {}) in {}; retry later or use non-screen tools",
                    self.holder.run, self.conversation
                )
            } else {
                write!(
                    f,
                    "the screen is currently in use by Run {} in {}; retry later or use non-screen tools",
                    self.holder.run, self.conversation
                )
            }
        } else {
            write!(
                f,
                "the screen is currently in use by another Run in {}; retry later or use non-screen tools",
                self.conversation
            )
        }
    }
}

/// Failure when checking or acquiring a Run-level screen lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenLeaseError {
    /// Another active Run currently holds the screen lease.
    Busy(Box<ScreenLeaseBusy>),
    /// The projection or screen state lock could not be read.
    StateLocked,
}

impl fmt::Display for ScreenLeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy(busy) => busy.fmt(f),
            Self::StateLocked => f.write_str("the Space state is locked"),
        }
    }
}

/// Releases one Run's screen lease when execution ends unless intentionally
/// kept across a pause (`Finished::Waiting` or `Finished::SteersPending`).
pub(crate) struct RunScreenLeaseGuard<'a> {
    screens: &'a Screens,
    run: Id,
    release_on_drop: bool,
}

impl<'a> RunScreenLeaseGuard<'a> {
    pub(crate) fn new(screens: &'a Screens, run: Id) -> Self {
        Self {
            screens,
            run,
            release_on_drop: true,
        }
    }

    /// Keeps the Run's screen lease held across an intentional active wait
    /// (such as Approval, Question, Vault, User takeover, or pending steer).
    pub(crate) fn keep(&mut self) {
        self.release_on_drop = false;
    }
}

impl Drop for RunScreenLeaseGuard<'_> {
    fn drop(&mut self) {
        if self.release_on_drop {
            self.screens.release_run_lease(self.run);
        }
    }
}

/// Builds a readable, visibility-checked busy description for `holder`.
fn describe_busy(
    state: &State,
    key: ScreenLeaseKey,
    holder: ScreenLeaseHolder,
    requester_bot: Id,
    acting: Id,
) -> ScreenLeaseBusy {
    let (conversation, visible_holder) = describe_holder_conversation(state, holder.chat, acting);
    let holder_bot_name = (visible_holder && holder.bot != requester_bot)
        .then(|| {
            state
                .bots
                .get(&holder.bot)
                .map(|bot| bot.name.trim())
                .filter(|name| !name.is_empty())
                .map(ToOwned::to_owned)
        })
        .flatten();
    ScreenLeaseBusy {
        key,
        holder,
        conversation,
        visible_holder,
        holder_bot_name,
    }
}

/// Formats the holding Run's Conversation without leaking foreign private
/// Group or Board names across Users.
fn describe_holder_conversation(state: &State, chat: Id, acting: Id) -> (String, bool) {
    if let Some(board) = state.boards.get(&chat) {
        if state.board_readable(board, acting, false) || board.owner == acting {
            let name = board.name.trim();
            let label = if name.is_empty() {
                format!("Board ({chat})")
            } else {
                format!("Board \"{name}\" ({chat})")
            };
            return (label, true);
        }
        return ("another Board".to_owned(), false);
    }
    if let Some(group) = state.groups.get(&chat) {
        if state.reads_group(chat, acting).is_some() || group.owner == acting {
            let name = group.name.trim();
            let label = if name.is_empty() {
                format!("Group ({chat})")
            } else {
                format!("Group \"{name}\" ({chat})")
            };
            return (label, true);
        }
        return ("another Group".to_owned(), false);
    }
    if let Some(view) = state.chats.get(&chat) {
        if view.owner == acting {
            return (format!("Chat ({chat})"), true);
        }
        return ("another Chat".to_owned(), false);
    }
    ("another conversation".to_owned(), false)
}

fn holder_is_active(state: &State, holder: ScreenLeaseHolder) -> bool {
    state
        .runs
        .get(&holder.run)
        .is_some_and(|view| view.status.is_active())
}

impl Screens {
    /// Non-mutating preflight check for whether `run` may use the screen of
    /// `(computer, bot)`.
    ///
    /// Returns `Ok(())` when the screen is unleased, already leased by `run`,
    /// or its recorded holder is no longer active in `state.runs`.
    pub fn check_run_lease(
        &self,
        computer: Id,
        bot: Id,
        run: Id,
        acting: Id,
    ) -> Result<(), ScreenLeaseError> {
        let state = self
            .state
            .read()
            .map_err(|_| ScreenLeaseError::StateLocked)?;
        let key = ScreenLeaseKey::from_screen_key(state.screen_key(computer, bot));
        let inner = self
            .inner
            .lock()
            .map_err(|_| ScreenLeaseError::StateLocked)?;
        let Some(holder) = inner.run_leases.get(&key).copied() else {
            return Ok(());
        };
        if holder.run == run || !holder_is_active(&state, holder) {
            return Ok(());
        }
        Err(ScreenLeaseError::Busy(Box::new(describe_busy(
            &state, key, holder, bot, acting,
        ))))
    }

    /// Acquires the Run-level screen lease for `(computer, bot)` on behalf of
    /// `run` in `chat`.
    ///
    /// Re-acquiring by the same `run` is idempotent. If a previously recorded
    /// holder is no longer active in `state.runs` (already terminal or
    /// evicted), its stale lease is reclaimed automatically. If another active
    /// Run holds the lease, fails immediately without blocking.
    pub fn acquire_run_lease(
        &self,
        computer: Id,
        bot: Id,
        run: Id,
        chat: Id,
        acting: Id,
    ) -> Result<ScreenLeaseKey, ScreenLeaseError> {
        let state = self
            .state
            .read()
            .map_err(|_| ScreenLeaseError::StateLocked)?;
        let key = ScreenLeaseKey::from_screen_key(state.screen_key(computer, bot));
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| ScreenLeaseError::StateLocked)?;
        if let Some(holder) = inner.run_leases.get(&key).copied() {
            if holder.run == run {
                return Ok(key);
            }
            if holder_is_active(&state, holder) {
                return Err(ScreenLeaseError::Busy(Box::new(describe_busy(
                    &state, key, holder, bot, acting,
                ))));
            }
        }
        inner
            .run_leases
            .insert(key, ScreenLeaseHolder { run, bot, chat });
        Ok(key)
    }

    /// Releases every Run-level screen lease currently held by `run`.
    pub fn release_run_lease(&self, run: Id) -> usize {
        let Ok(mut inner) = self.inner.lock() else {
            return 0;
        };
        let before = inner.run_leases.len();
        inner.run_leases.retain(|_, holder| holder.run != run);
        before.saturating_sub(inner.run_leases.len())
    }

    /// Returns the Run currently recorded as holding `key`, if any.
    #[must_use]
    pub fn run_lease_holder(&self, key: ScreenLeaseKey) -> Option<ScreenLeaseHolder> {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| inner.run_leases.get(&key).copied())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;
    use neha::record::ComputerSharing;
    use neha_record::state::{
        BoardView, BotView, ChatStatus, ChatView, ComputerView, FatalHandlers, GroupView,
        HotControlState, RunStatus, RunView, SharedState, State,
    };
    use serde_json::json;

    use super::{RunScreenLeaseGuard, ScreenLeaseError, ScreenLeaseKey};
    use crate::screens::{ControlClaim, Screens};

    fn computer(id: Id, owner: Id, kind: &str) -> ComputerView {
        ComputerView {
            id,
            paired: None,
            owner,
            kind: kind.to_owned(),
            online: true,
            workspace: "/workspace".to_owned(),
            name: kind.to_owned(),
            sharing: ComputerSharing::Exclusive,
            space: false,
            screen_geometry: None,
            screen: true,
            supports_local_viewing: kind == "local",
            supports_local_control: kind == "local",
            screen_viewers: Some(0),
            app_control: kind == "local",
            permissions: Vec::new(),
            mcp_servers: None,
            mcp_error: None,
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
            update_status: None,
            update_target_version: None,
            update_target_build_id: None,
            update_capability: None,
            missing_capabilities: None,
        }
    }

    fn bot(id: Id, owner: Id, computer: Id, name: &str) -> BotView {
        serde_json::from_value(json!({
            "id": id,
            "owner": owner,
            "name": name,
            "computer": computer,
            "chat": Id::new(),
        }))
        .expect("valid test BotView")
    }

    fn active_run(
        id: Id,
        bot: Id,
        chat: Id,
        acting: Id,
        computer: Id,
        status: RunStatus,
    ) -> RunView {
        serde_json::from_value(json!({
            "id": id,
            "seq": "1",
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "command": Id::new(),
            "message": Id::new(),
            "computer": computer,
            "status": status,
            "steps": [],
            "actions": [],
        }))
        .expect("valid test RunView")
    }

    fn chat_view(id: Id, owner: Id, bot: Id) -> ChatView {
        ChatView {
            id,
            owner,
            bot,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
        }
    }

    fn group_view(id: Id, owner: Id, name: &str) -> GroupView {
        GroupView {
            id,
            owner,
            name: name.to_owned(),
            description: None,
            created: neha::time::Timestamp::UNIX_EPOCH,
            members: Vec::new(),
            everyone: None,
            status: ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,
        }
    }

    fn board_view(id: Id, owner: Id, name: &str) -> BoardView {
        BoardView {
            board: id,
            owner,
            name: name.to_owned(),
            description: None,
            created: neha::time::Timestamp::UNIX_EPOCH,
            archived: false,
            standalone: true,
            claimants: Vec::new(),
            tags: Vec::new(),
            members: Vec::new(),
            everyone: None,
            deleted_bots: Vec::new(),
            canvas: None,
            canvas_present: None,
        }
    }

    fn screens_with(init: impl FnOnce(&mut State)) -> (SharedState, Screens) {
        let mut hot = HotControlState::default();
        init(&mut hot);
        let shared = SharedState::new(hot, Arc::new(FatalHandlers::default()));
        let screens = Screens::with_state(shared.clone());
        (shared, screens)
    }

    #[test]
    fn hosted_lease_is_exclusive_per_bot_idempotent_and_names_board_holder() {
        let owner = Id::new();
        let comp = Id::new();
        let bot_a = Id::new();
        let bot_b = Id::new();
        let board = Id::new();
        let chat = Id::new();
        let run_1 = Id::new();
        let run_2 = Id::new();
        let run_other_bot = Id::new();

        let (state, screens) = screens_with(|s| {
            s.computers.insert(comp, computer(comp, owner, "hosted"));
            s.bots.insert(bot_a, bot(bot_a, owner, comp, "Alpha"));
            s.bots.insert(bot_b, bot(bot_b, owner, comp, "Beta"));
            s.boards.insert(board, board_view(board, owner, "Sprint 4"));
            s.chats.insert(chat, chat_view(chat, owner, bot_a));
            s.runs.insert(
                run_1,
                active_run(run_1, bot_a, board, owner, comp, RunStatus::Running),
            );
            s.runs.insert(
                run_2,
                active_run(run_2, bot_a, chat, owner, comp, RunStatus::Running),
            );
            s.runs.insert(
                run_other_bot,
                active_run(run_other_bot, bot_b, chat, owner, comp, RunStatus::Running),
            );
        });

        let key_a = screens
            .acquire_run_lease(comp, bot_a, run_1, board, owner)
            .expect("first Run acquires Hosted lease");
        assert_eq!(
            key_a,
            ScreenLeaseKey::Exclusive {
                computer: comp,
                bot: bot_a
            }
        );
        // Same Run re-acquiring is idempotent.
        assert_eq!(
            screens.acquire_run_lease(comp, bot_a, run_1, board, owner),
            Ok(key_a)
        );
        // Another Run of the same Bot is refused without blocking, naming Run 1 and Board.
        let err = screens
            .acquire_run_lease(comp, bot_a, run_2, chat, owner)
            .expect_err("second Run of same Bot must be refused");
        let text = err.to_string();
        assert!(
            text.contains(&run_1.to_string())
                && text.contains("Board \"Sprint 4\"")
                && text.contains(&board.to_string()),
            "{text}"
        );
        // Another Bot on the same Hosted Computer gets its own independent lease.
        let key_b = screens
            .acquire_run_lease(comp, bot_b, run_other_bot, chat, owner)
            .expect("other Bot has its own Hosted screen");
        assert_eq!(
            key_b,
            ScreenLeaseKey::Exclusive {
                computer: comp,
                bot: bot_b
            }
        );
        // Explicit release lets Run 2 acquire immediately.
        assert_eq!(screens.release_run_lease(run_1), 1);
        assert_eq!(
            screens.acquire_run_lease(comp, bot_a, run_2, chat, owner),
            Ok(key_a)
        );
        // Defensive reclamation: if Run 2 becomes terminal or evicted without
        // explicit release, Run 1 can reclaim the lease automatically.
        state.write().unwrap().runs.get_mut(&run_2).unwrap().status = RunStatus::Failed;
        assert_eq!(
            screens.acquire_run_lease(comp, bot_a, run_1, board, owner),
            Ok(key_a)
        );
        state.write().unwrap().runs.remove(&run_1);
        assert_eq!(
            screens.acquire_run_lease(comp, bot_a, run_2, chat, owner),
            Ok(key_a)
        );
    }

    #[test]
    fn local_lease_is_shared_across_bots_and_redacts_unreadable_foreign_conversations() {
        let alice = Id::new();
        let bob = Id::new();
        let comp = Id::new();
        let bot_a = Id::new();
        let bot_b = Id::new();
        let group = Id::new();
        let chat_b = Id::new();
        let run_a = Id::new();
        let run_b = Id::new();

        let (_state, screens) = screens_with(|s| {
            s.computers.insert(comp, computer(comp, alice, "local"));
            s.bots.insert(bot_a, bot(bot_a, alice, comp, "Alpha"));
            s.bots.insert(bot_b, bot(bot_b, alice, comp, "Beta"));
            s.groups
                .insert(group, group_view(group, alice, "Secret Roadmap"));
            s.chats.insert(chat_b, chat_view(chat_b, alice, bot_b));
            s.runs.insert(
                run_a,
                active_run(run_a, bot_a, group, alice, comp, RunStatus::Running),
            );
            s.runs.insert(
                run_b,
                active_run(run_b, bot_b, chat_b, alice, comp, RunStatus::Running),
            );
        });

        let key = screens
            .acquire_run_lease(comp, bot_a, run_a, group, alice)
            .expect("Bot A acquires Local screen lease");
        assert_eq!(key, ScreenLeaseKey::Shared { computer: comp });

        // Same User (Alice) on Bot B sees Bot A's name, Run ID, and Group name + ID.
        let same_user_err = screens
            .acquire_run_lease(comp, bot_b, run_b, chat_b, alice)
            .expect_err("Bot B cannot collide on shared Local screen");
        let same_user_text = same_user_err.to_string();
        assert!(
            same_user_text.contains("Alpha")
                && same_user_text.contains(&run_a.to_string())
                && same_user_text.contains("Group \"Secret Roadmap\"")
                && same_user_text.contains(&group.to_string()),
            "{same_user_text}"
        );

        // Foreign User (Bob, not a member of Alice's private Group) is still
        // refused without leaking the private Group name or Run ID.
        let foreign_err = screens
            .acquire_run_lease(comp, bot_b, run_b, chat_b, bob)
            .expect_err("foreign User is also refused");
        assert!(matches!(foreign_err, ScreenLeaseError::Busy(_)));
        let foreign_text = foreign_err.to_string();
        assert!(
            !foreign_text.contains("Secret Roadmap")
                && !foreign_text.contains(&run_a.to_string())
                && foreign_text.contains("another Group"),
            "{foreign_text}"
        );
    }

    #[test]
    fn guard_keeps_lease_on_waiting_and_releases_on_drop_and_lifecycle_teardown() {
        let owner = Id::new();
        let comp = Id::new();
        let bot_id = Id::new();
        let chat = Id::new();
        let run = Id::new();

        let (_state, screens) = screens_with(|s| {
            s.computers.insert(comp, computer(comp, owner, "hosted"));
            s.bots.insert(bot_id, bot(bot_id, owner, comp, "Alpha"));
            s.runs.insert(
                run,
                active_run(run, bot_id, chat, owner, comp, RunStatus::Running),
            );
        });

        let key = ScreenLeaseKey::Exclusive {
            computer: comp,
            bot: bot_id,
        };
        // Keeping the guard preserves the lease across Finished::Waiting.
        {
            let mut guard = RunScreenLeaseGuard::new(&screens, run);
            screens
                .acquire_run_lease(comp, bot_id, run, chat, owner)
                .unwrap();
            guard.keep();
        }
        assert!(screens.run_lease_holder(key).is_some());

        // Dropping an unkept guard releases the lease.
        {
            let _guard = RunScreenLeaseGuard::new(&screens, run);
        }
        assert!(screens.run_lease_holder(key).is_none());

        // Bot teardown and Computer release both clear held Run leases.
        screens
            .acquire_run_lease(comp, bot_id, run, chat, owner)
            .unwrap();
        let _ = screens.close_for_bot_locked(bot_id);
        assert!(screens.run_lease_holder(key).is_none());

        screens
            .acquire_run_lease(comp, bot_id, run, chat, owner)
            .unwrap();
        screens.release_computer(comp);
        assert!(screens.run_lease_holder(key).is_none());
    }

    #[test]
    fn user_takeover_claim_succeeds_while_a_run_holds_the_screen_lease() {
        let owner = Id::new();
        let comp = Id::new();
        let bot_id = Id::new();
        let chat = Id::new();
        let run = Id::new();

        let (_state, screens) = screens_with(|s| {
            s.computers.insert(comp, computer(comp, owner, "hosted"));
            s.bots.insert(bot_id, bot(bot_id, owner, comp, "Alpha"));
            s.runs.insert(
                run,
                active_run(run, bot_id, chat, owner, comp, RunStatus::Running),
            );
        });

        screens
            .acquire_run_lease(comp, bot_id, run, chat, owner)
            .expect("Run holds screen lease");
        let viewer = screens.open(comp, bot_id, owner);
        let claimed = screens
            .claim(&viewer.session)
            .expect("User takeover always takes precedence over a Run screen lease");
        assert!(matches!(claimed, ControlClaim::Claimed(_)));
        assert!(screens.controlled(comp, bot_id));
        assert!(screens.blocks_action(comp, bot_id, true));
    }
}
