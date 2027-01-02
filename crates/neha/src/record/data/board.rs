//! Task and Board event data and wire vocabulary.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::id::Id;
use crate::record::{EventDataError, GroupPrincipal, GroupRole};

/// The largest Board Canvas, in UTF-8 bytes.
pub const MAX_BOARD_CANVAS_BYTES: usize = 64 * 1024;

/// The longest readable title a Task may carry, in characters.
pub const MAX_TASK_TITLE_CHARS: usize = 120;

/// The longest reason or completion summary a Task transition may carry, in
/// characters.
pub const MAX_TASK_REASON_CHARS: usize = 160;

/// Checks an optional Task transition reason or completion summary.
///
/// A reason must be bounded, non-blank, and free of control characters. An
/// absent reason is allowed for states that need none.
pub fn validate_task_reason(reason: Option<&str>) -> Result<(), EventDataError> {
    let Some(reason) = reason else {
        return Ok(());
    };
    if reason.trim().is_empty()
        || reason.chars().count() > MAX_TASK_REASON_CHARS
        || reason.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(format!(
            "a Task reason must be 1 to {MAX_TASK_REASON_CHARS} characters without control characters"
        )));
    }
    Ok(())
}

/// Checks an optional Task title (and its companion clear flag).
///
/// A Task title must be bounded, printable, non-blank, and not a bare
/// `@mention` handle (such as `@Neha`) with no real topic text.
pub fn validate_task_title(title: Option<&str>, clear: bool) -> Result<(), EventDataError> {
    if clear && title.is_some() {
        return Err(EventDataError::Data(
            "a Task update cannot both set and clear its title".to_owned(),
        ));
    }
    let Some(title) = title else {
        return Ok(());
    };
    let trimmed = title.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_TASK_TITLE_CHARS
        || title.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(format!(
            "a Task title must be 1 to {MAX_TASK_TITLE_CHARS} characters without control characters"
        )));
    }
    if trimmed.starts_with('@') && !trimmed.contains(char::is_whitespace) {
        return Err(EventDataError::Data(
            "a Task title cannot be a bare @mention".to_owned(),
        ));
    }
    Ok(())
}

/// Picks the card title for a Task created from free text.
///
/// An explicit non-blank title wins; otherwise the first line that passes
/// [`validate_task_title`] becomes the title, and unusable text falls back to
/// `Task`.
pub fn fallback_task_card_title(title: Option<&str>, text: &str) -> String {
    if let Some(explicit) = title.map(str::trim).filter(|value| !value.is_empty()) {
        return explicit.to_owned();
    }
    text.lines()
        .filter_map(|line| {
            let cleaned: String = line
                .trim()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(MAX_TASK_TITLE_CHARS)
                .collect();
            let cleaned = cleaned.trim();
            (!cleaned.is_empty() && validate_task_title(Some(cleaned), false).is_ok())
                .then(|| cleaned.to_owned())
        })
        .next()
        .unwrap_or_else(|| "Task".to_owned())
}

/// One Task's lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Parked or under alignment in Backlog; never auto-claimed or auto-completed.
    Draft,
    /// Its dependencies are not complete.
    Waiting,
    /// It may be claimed and run.
    Ready,
    /// A Bot is working on it.
    Claimed,
    /// Between Runs of an active Task: `claimed` ended without completion and
    /// no Run owns the Task right now.
    InProgress,
    /// Its Run waits for a Question or Approval.
    Blocked,
    /// A User stopped its bound Run; it waits for the User to continue.
    Paused,
    /// Explicitly completed by a Bot or a User.
    Completed,
    /// Its Run failed.
    Failed,
    /// A User canceled it.
    Canceled,
}

impl TaskState {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Waiting => "waiting",
            Self::Ready => "ready",
            Self::Claimed => "claimed",
            Self::InProgress => "in_progress",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    /// Whether a Task in `self` may move to `target`.
    ///
    /// `Canceled` is terminal and accepts no transitions. Non-canceled states
    /// accept same-state updates (such as rebinding an active claim or updating
    /// a `blocked` reason).
    #[must_use]
    pub const fn can_transition_to(self, target: Self) -> bool {
        matches!(
            (self, target),
            (
                Self::Draft,
                Self::Draft
                    | Self::Ready
                    | Self::Waiting
                    | Self::InProgress
                    | Self::Completed
                    | Self::Canceled
            ) | (
                Self::Waiting,
                Self::Draft | Self::Waiting | Self::Ready | Self::Completed | Self::Canceled
            ) | (
                Self::Ready,
                Self::Draft
                    | Self::Waiting
                    | Self::Ready
                    | Self::Claimed
                    | Self::InProgress
                    | Self::Blocked
                    | Self::Completed
                    | Self::Canceled
            ) | (
                Self::Claimed,
                Self::Draft
                    | Self::Ready
                    | Self::Claimed
                    | Self::InProgress
                    | Self::Blocked
                    | Self::Paused
                    | Self::Completed
                    | Self::Failed
                    | Self::Canceled
            ) | (
                Self::InProgress,
                Self::Draft
                    | Self::Waiting
                    | Self::Ready
                    | Self::Claimed
                    | Self::InProgress
                    | Self::Blocked
                    | Self::Paused
                    | Self::Completed
                    | Self::Failed
                    | Self::Canceled
            ) | (
                Self::Blocked,
                Self::Draft
                    | Self::Waiting
                    | Self::Ready
                    | Self::Claimed
                    | Self::InProgress
                    | Self::Blocked
                    | Self::Paused
                    | Self::Completed
                    | Self::Failed
                    | Self::Canceled
            ) | (
                Self::Paused,
                Self::Draft
                    | Self::Waiting
                    | Self::Ready
                    | Self::InProgress
                    | Self::Paused
                    | Self::Canceled
            ) | (
                Self::Completed,
                Self::Draft | Self::Waiting | Self::Ready | Self::InProgress | Self::Completed
            ) | (
                Self::Failed,
                Self::Draft
                    | Self::Waiting
                    | Self::Ready
                    | Self::InProgress
                    | Self::Completed
                    | Self::Failed
                    | Self::Canceled
            )
        )
    }
}

/// Who initiated a Task state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum TaskTransitionSource {
    /// Derived automatically by the Space runtime (scheduler, commit reactor, recovery).
    Runtime,
    /// Explicitly invoked by a Bot tool (`task_complete`, `task_set_state`, `task_release`, `task_fail`).
    Bot,
    /// Explicitly invoked by a User command/UI action or a User reply unblocking an unbound `blocked` Task.
    User,
}

/// The data of `neha.task.created`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct TaskCreated {
    /// The Task.
    pub task: Id,
    /// The Group the Task belongs to.
    pub group: Id,
    /// The Message that heads the Task's Thread.
    pub root_message: Id,
    /// An optional short human-readable title; absent falls back to the Thread preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// The User the Task belongs to.
    pub owner: Id,
    /// A named Bot, when the Task names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee: Option<Id>,
    /// The labels a Board matches.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    #[serde(default)]
    pub needs: Vec<Id>,
    /// The state the Task starts in.
    pub state: TaskState,
    /// The source Group when this Task was promoted from a Message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_group: Option<Id>,
    /// The original Root Message when this Task was promoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_message: Option<Id>,
    /// The verified User Message the Task was created from, when it came from
    /// one.
    ///
    /// Only a Message authored by the acting User is recorded; a Bot-written
    /// Thread root or Task text is never trusted as the origin. A record
    /// written before the field existed reads as none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin_message: Option<Id>,
    /// Whether the creating Run had read external content.
    ///
    /// A Bot Run that read outside the Space's own machines passes the taint
    /// to the Task it creates, so a later Run claiming the Task stays external
    /// from enqueue on. A record written before the field existed reads as
    /// false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub external_taint: Option<bool>,
}

impl TaskCreated {
    /// Checks the title a Task creation carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_task_title(self.title.as_deref(), false)
    }
}

/// The data of `neha.task.updated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct TaskUpdated {
    /// The Task.
    pub task: Id,
    /// The new human-readable title, when the change sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// Whether the change clears the explicit title back to Thread preview fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub clear_title: Option<bool>,
    /// The new named Bot, when the change names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee: Option<Id>,
    /// Whether the change removes the current assignee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub clear_assignee: Option<bool>,
    /// The new labels, when the change replaces them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tags: Option<Vec<String>>,
    /// The new dependency list, when the change replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub needs: Option<Vec<Id>>,
}

impl TaskUpdated {
    /// Checks the title an update sets or clears.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_task_title(self.title.as_deref(), self.clear_title.unwrap_or(false))
    }
}

/// The data of `neha.task.state_changed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct TaskStateChanged {
    /// The Task.
    pub task: Id,
    /// Its new state.
    pub state: TaskState,
    /// The Run bound to the Task, when a state names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<Id>,
    /// The Bot that claimed it, when a state names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<Id>,
    /// The User or Bot that changed it.
    pub by: Id,
    /// Why it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// Who initiated this transition (`runtime`, `bot`, or `user`).
    /// Omitted before Schema 81 contract so N-1 readers never reject unknown fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<TaskTransitionSource>,
}

impl TaskStateChanged {
    /// Checks the transition's reason.
    pub fn validate(&self) -> Result<(), EventDataError> {
        // Schema 81 writers always set `source` and normalize reasons; pre-81
        // historical events (`source: None`) may carry unbounded or multiline
        // failure reasons and must continue to decode cleanly on replay.
        if self.source.is_some() {
            validate_task_reason(self.reason.as_deref())?;
        }
        Ok(())
    }
}

/// The data of `neha.board.created`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardCreated {
    /// The Board.
    pub board: Id,
    /// The User who owns it.
    pub owner: Id,
    /// Its name.
    pub name: String,
    /// The Bots that may claim its Tasks.
    pub claimants: Vec<Id>,
    /// The labels its Tasks match.
    pub tags: Vec<String>,
    /// Whether this Board is a container. Older records describe attached Boards.
    #[serde(default)]
    pub standalone: bool,
    /// A one-line description of what the Board is for; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
}

impl BoardCreated {
    /// Checks the description a creation carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        crate::record::validate_description(self.description.as_deref(), false)
    }
}

/// The data of `neha.board.updated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardUpdated {
    /// The Board.
    pub board: Id,
    /// Its new name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// Its new claimants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub claimants: Option<Vec<Id>>,
    /// Its new labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tags: Option<Vec<String>>,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    /// Whether the description goes back to none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
}

impl BoardUpdated {
    /// Checks the description an update sets or clears.
    pub fn validate(&self) -> Result<(), EventDataError> {
        crate::record::validate_description(self.description.as_deref(), self.clear_description)
    }
}

/// The data of `neha.board.grant_set`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardGrantSet {
    /// The standalone Board.
    pub board: Id,
    /// The recipient of the Grant.
    pub principal: GroupPrincipal,
    /// The role granted.
    pub role: GroupRole,
}

impl BoardGrantSet {
    /// Checks the role the principal may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.principal.validate_role(self.role)
    }
}

/// The data of `neha.board.grant_revoked`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardGrantRevoked {
    /// The standalone Board.
    pub board: Id,
    /// The principal whose Grant was revoked.
    pub principal: GroupPrincipal,
}

/// The data of `neha.board.archived`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardArchived {
    /// The standalone Board.
    pub board: Id,
    /// True for archival and false for restoration.
    pub archived: bool,
}

/// The data of `neha.board.canvas_saved`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardCanvasSaved {
    /// The standalone Board.
    pub board: Id,
    /// Legacy named-document label from pre-unified Board Canvas records.
    ///
    /// Current writes always omit this field (`None`); old records that carry
    /// a document name still decode and fold cleanly onto the Board's single
    /// Canvas on replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub doc: Option<String>,
    /// The next revision of the Board's Canvas.
    pub revision: u64,
    /// The replacement Markdown; an empty string clears the Canvas.
    pub content: String,
}

impl BoardCanvasSaved {
    /// Checks one save independently of earlier revisions on the Board.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.revision == 0 {
            return Err(EventDataError::Data(
                "a Canvas revision starts at one".to_owned(),
            ));
        }
        if let Some(doc) = &self.doc
            && (doc.trim().is_empty() || doc.trim().len() > 64 || doc.chars().any(char::is_control))
        {
            return Err(EventDataError::Data(
                "a legacy Canvas document name must be bounded without control characters"
                    .to_owned(),
            ));
        }
        if self.content.len() > MAX_BOARD_CANVAS_BYTES || self.content.contains('\0') {
            return Err(EventDataError::Data(
                "a Canvas holds bounded UTF-8 Markdown without NUL".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.board.deleted`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BoardDeleted {
    /// The Board.
    pub board: Id,
    /// The Board's owner, for the deletion's audience.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// The Groups the Board was attached to, for the deletion's audience.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Id>,
    /// Sorted User IDs including the Owner. Empty for legacy Boards.
    #[serde(default)]
    pub members: Vec<Id>,
    /// Whether every User could read the standalone Board.
    #[serde(default)]
    pub was_public: bool,
}
