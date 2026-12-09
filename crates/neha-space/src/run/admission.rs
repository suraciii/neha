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
    use super::*;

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
