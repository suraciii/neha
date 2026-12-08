//! Run admission: where a new Run joins its Bot's queue.
//!
//! Planning is a pure read of the projection. The caller holds the Bot's
//! admit lock while it plans and records the Run, so the place it confirms is
//! the place the queue holds. A Message never ends a live Run; its new Run
//! joins the back of the Bot's active Runs.
//!
//! The pump starts and resumes Runs ([`crate::runs`]); this module only says
//! where a Run the record now holds belongs.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::json;

use crate::server::ApiError;
use crate::state::State;

/// The place a new Run takes in its Bot's queue.
///
/// Every Running and Queued Run holds a place. Waiting Runs hold none.
pub(crate) fn queue_position(state: &State, bot: Id) -> Result<u32, ApiError> {
    let active = u64::try_from(state.active_runs(bot).len())
        .map_err(|_| ApiError::internal("too many runs are active"))?;
    queue_position_after(active)
}

/// The place a new Run takes when the caller read the active count from the
/// projection. The Bot's admit lock keeps that count stable until the Run is
/// recorded, so the send path never walks the Hot Run map.
pub(crate) fn queue_position_after(active: u64) -> Result<u32, ApiError> {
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
pub(crate) fn working_directory(
    cwd: &str,
    style: neha::folder::PathStyle,
) -> Result<String, ApiError> {
    neha::folder::normalize_folder_for(cwd, style).map_err(|error| match error {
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
        neha::folder::FolderError::Unsupported => ApiError::invalid_argument(
            "a working directory must use a drive-letter absolute path, not a UNC or device path",
        ),
        neha::folder::FolderError::InvalidComponent => {
            ApiError::invalid_argument("a working directory component cannot end in a space or dot")
        }
        neha::folder::FolderError::DriveRoot => {
            ApiError::invalid_argument("a working directory cannot be a drive root")
        }
    })
}

#[cfg(test)]
mod tests {
    use neha::seq::Seq;

    use super::*;
    use crate::state::{RunStatus, RunView};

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
                result: None,
                delivered: false,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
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
                thread_id: None,
                seq: Seq::from_i64(seq).unwrap(),
                started: None,
                started_at: None,
                finished_at: None,
                status,
                reply: None,
                usage: None,
                usage_seq: Seq::ZERO,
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
    fn a_running_run_keeps_its_place_in_the_count() {
        let (bot, chat, acting) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        add_run(&mut state, bot, chat, acting, RunStatus::Running, 1);
        add_run(&mut state, bot, chat, acting, RunStatus::Queued, 2);
        assert_eq!(queue_position(&state, bot).unwrap(), 3);
    }

    #[test]
    fn a_waiting_run_never_held_a_place() {
        let (bot, chat, acting) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        add_run(&mut state, bot, chat, acting, RunStatus::Waiting, 1);
        add_run(&mut state, bot, chat, acting, RunStatus::Queued, 2);
        // The Waiting Run holds no place, so the queued one behind it is one.
        assert_eq!(queue_position(&state, bot).unwrap(), 2);
    }

    #[test]
    fn a_working_directory_folds_separators_and_refuses_a_climb() {
        assert_eq!(
            working_directory("//tmp//a/./b", neha::folder::PathStyle::Posix).unwrap(),
            "/tmp/a/b"
        );
        assert!(working_directory("relative", neha::folder::PathStyle::Posix).is_err());
        assert!(working_directory("/tmp/../etc", neha::folder::PathStyle::Posix).is_err());
        assert!(working_directory("", neha::folder::PathStyle::Posix).is_err());
        assert_eq!(
            working_directory("c:/work//repo", neha::folder::PathStyle::Windows).unwrap(),
            r"C:\work\repo"
        );
        assert!(working_directory(r"\\server\share", neha::folder::PathStyle::Windows).is_err());
    }
}
