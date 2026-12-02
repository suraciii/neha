//! Run admission: where a new Run joins its Bot's queue.
//!
//! Planning is a pure read of the projection. The caller holds the Bot's
//! admit lock while it plans and records the Run, so the place it confirms is
//! the place the queue holds. A Message that supersedes a live Run plans
//! around the end the caller records in the same transaction.
//!
//! The pump starts and resumes Runs ([`crate::runs`]); this module only says
//! where a Run the record now holds belongs.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::json;

use crate::server::ApiError;
use crate::state::{RunStatus, RunView, State};

/// The live Run a Message from this Acting User supersedes.
///
/// A Conversation follows one Run per Bot and Acting User: the Running or
/// Waiting Run this Message would answer. The current send path ends it
/// before the new Run is queued; a later change stops redirecting and steers
/// instead, which is a behavior change this planning layer only prepares
/// for.
pub(crate) fn redirected_run(state: &State, chat: Id, bot: Id, acting: Id) -> Option<RunView> {
    state
        .chat_active_runs(chat)
        .into_iter()
        .find(|run| {
            run.bot == bot
                && run.acting == acting
                && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
        })
        .cloned()
}

/// The place a new Run takes in its Bot's queue.
///
/// A Running Run that this Message supersedes no longer holds its place; a
/// Waiting Run never held one. The caller records the superseding end and
/// this Run in one transaction.
pub(crate) fn queue_position(
    state: &State,
    bot: Id,
    redirected: Option<&RunView>,
) -> Result<u32, ApiError> {
    let mut active = state.active_runs(bot).len();
    if redirected.is_some_and(|run| run.status == RunStatus::Running) {
        active = active.saturating_sub(1);
    }

    u32::try_from(active)
        .ok()
        .and_then(|active| active.checked_add(1))
        .ok_or_else(|| ApiError::internal("too many runs are active"))
}

/// The Run a Message queued, as the record names it.
pub(crate) struct NewRun {
    /// The Bot whose queue the Run joins.
    pub(crate) bot: Id,
    /// The Run identifier.
    pub(crate) run: Id,
    /// The Conversation the Run answers in.
    pub(crate) chat: Id,
    /// The Message that started it.
    pub(crate) message: Id,
    /// The command that started it.
    pub(crate) command: Id,
    /// The User the Bot acts for.
    pub(crate) acting: Id,
    /// Whether the command settles when the Run ends.
    pub(crate) settles_command: bool,
    /// The creating session's IANA time zone, when the run came from a User.
    pub(crate) session_time_zone: Option<String>,
}

/// Records a Run at the back of its Bot's queue.
///
/// A Group broadcast may finish silently when its Bot has nothing to say; a
/// Chat send always answers. The caller decides which applies before it
/// records the Run.
pub(crate) fn queued_draft(new: &NewRun, allow_silent: bool) -> EventDraft {
    EventDraft::new(
        EventKind::RunQueued,
        Author::Bot(new.bot),
        json!({
            "run": new.run,
            "chat": new.chat,
            "bot": new.bot,
            "message": new.message,
            "command": new.command,
            "settles_command": new.settles_command,
            "allow_silent": allow_silent,
            "session_time_zone": new.session_time_zone,
        }),
    )
    .acting(new.acting)
}

/// Records the directory a Run works in.
pub(crate) fn context_draft(bot: Id, run: Id, cwd: &str, writable: bool, acting: Id) -> EventDraft {
    EventDraft::new(
        EventKind::RunContext,
        Author::Bot(bot),
        json!({
            "run": run,
            "working_dir": cwd,
            "writable": writable,
        }),
    )
    .acting(acting)
}

/// Returns the directory a Run named, in the form the Space records.
///
/// The directory must be absolute and inside no `..` climb, so the directory
/// a card shows and a Computer grants is the directory the owner named.
/// Repeated separators and `.` components fold away.
pub(crate) fn working_directory(cwd: &str) -> Result<String, ApiError> {
    neha::folder::normalize_folder(cwd).map_err(|error| match error {
        neha::folder::FolderError::Empty => {
            ApiError::invalid_argument("a working directory cannot be empty")
        }
        neha::folder::FolderError::Relative => {
            ApiError::invalid_argument("a working directory must be an absolute path")
        }
        neha::folder::FolderError::ParentDir => {
            ApiError::invalid_argument("a working directory cannot contain `..`")
        }
        neha::folder::FolderError::Nul => {
            ApiError::invalid_argument("a working directory cannot contain NUL")
        }
    })
}

#[cfg(test)]
mod tests {
    use neha::seq::Seq;

    use super::*;

    fn add_run(
        state: &mut State,
        bot: Id,
        chat: Id,
        acting: Id,
        status: RunStatus,
        seq: i64,
    ) -> Id {
        let id = Id::new();
        state.runs.insert(
            id,
            RunView {
                id,
                chat,
                bot,
                acting,
                command: Id::new(),
                settles_command: false,
                allow_silent: false,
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
                message: Id::new(),
                seq: Seq::from_i64(seq).unwrap(),
                started: None,
                status,
                reply: None,
                usage: None,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
            },
        );

        id
    }

    #[test]
    fn a_running_redirect_keeps_its_place_out_of_the_count() {
        let (bot, chat, acting) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        add_run(&mut state, bot, chat, acting, RunStatus::Running, 1);
        add_run(&mut state, bot, chat, acting, RunStatus::Queued, 2);
        let redirected = redirected_run(&state, chat, bot, acting).expect("the Running Run");
        assert_eq!(queue_position(&state, bot, Some(&redirected)).unwrap(), 2);
    }

    #[test]
    fn a_waiting_redirect_never_held_a_place() {
        let (bot, chat, acting) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        add_run(&mut state, bot, chat, acting, RunStatus::Waiting, 1);
        add_run(&mut state, bot, chat, acting, RunStatus::Queued, 2);
        let redirected = redirected_run(&state, chat, bot, acting).expect("the Waiting Run");
        // The Waiting Run holds no place, so the queued one behind it is
        // still one active place: a wrong subtraction would report 1.
        assert_eq!(queue_position(&state, bot, Some(&redirected)).unwrap(), 2);
    }

    #[test]
    fn a_message_supersedes_only_its_own_conversation_and_acting_user() {
        let (bot, chat, acting, other) = (Id::new(), Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        add_run(&mut state, bot, chat, other, RunStatus::Running, 1);
        assert!(redirected_run(&state, chat, bot, acting).is_none());
        let other_chat = Id::new();
        add_run(&mut state, bot, other_chat, acting, RunStatus::Running, 2);
        assert!(redirected_run(&state, chat, bot, acting).is_none());
    }

    #[test]
    fn a_working_directory_folds_separators_and_refuses_a_climb() {
        assert_eq!(working_directory("//tmp//a/./b").unwrap(), "/tmp/a/b");
        assert!(working_directory("relative").is_err());
        assert!(working_directory("/tmp/../etc").is_err());
        assert!(working_directory("").is_err());
    }
}
