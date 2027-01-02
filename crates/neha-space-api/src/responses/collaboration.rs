use crate::state::{ChatView, PageView};
use neha::id::Id;
use neha::record::{GroupPrincipal, GroupRole, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The Group a `group_create` made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupCreateResult {
    /// The Group.
    pub group: Id,
    /// Whether this command created it.
    pub created: bool,
    /// The User who asked.
    pub user: Id,
    /// Whether the Group is public.
    pub public: bool,
}

/// The Group a `group_update` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupUpdateResult {
    /// The Group.
    pub group: Id,
    /// The User who asked.
    pub user: Id,
}

/// The grant a `group_grant_set` recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupGrantSetResult {
    /// The Group.
    pub group: Id,
    /// The User who asked.
    pub user: Id,
    /// The principal the grant covers, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub principal: Option<GroupPrincipal>,
    /// The role granted, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<GroupRole>,
}

/// The revoked grant a `group_grant_revoke` recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupGrantRevokeResult {
    /// The Group.
    pub group: Id,
    /// The User who asked.
    pub user: Id,
    /// The principal whose grant was revoked, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub principal: Option<GroupPrincipal>,
}

/// The subscription a `group_bot_subscribe` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupBotSubscribeResult {
    /// The Group.
    pub group: Id,
    /// The Bot.
    pub bot: Id,
    /// How the Bot answers new Messages.
    pub subscription: neha::record::GroupBotSubscription,
    /// The User who asked.
    pub user: Id,
}

/// A Group member change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupMemberResult {
    /// The Group.
    pub group: Id,
    /// The User whose membership changed.
    pub user: Id,
}

/// The Group a leave ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupLeaveResult {
    /// The Group.
    pub group: Id,
    /// The User who left.
    pub user: Id,
}

/// The Group an archive or restore changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupArchiveResult {
    /// The Group.
    pub group: Id,
    /// True when archived, false when restored.
    pub archived: bool,
}

/// The Thread an archive or restore changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ThreadArchiveResult {
    /// The Group or standalone Board that holds the Thread.
    pub chat: Id,
    /// The Thread's root Message.
    pub thread: Id,
    /// True when archived, false when restored.
    pub archived: bool,
}

/// What a `work_plan_clear` cleared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct WorkPlanClearResult {
    /// The 1:1 Chat or Group/Board container.
    pub chat: Id,
    /// The Group or Board Thread; absent for a 1:1 Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// Always true.
    pub cleared: bool,
}

/// The Task an archive or restore changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskArchiveResult {
    /// The Task.
    pub task: Id,
    /// True when archived, false when restored.
    pub archived: bool,
}

/// One completed Task skipped by a bulk archive, with the reason it stayed
/// active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskArchiveSkip {
    /// The Task left active.
    pub task: Id,
    /// Why the Task could not be archived.
    pub reason: String,
}

/// What a bulk archive of one container's completed Tasks did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskArchiveCompletedResult {
    /// The Group or standalone Board.
    pub chat: Id,
    /// The Tasks archived in this command.
    pub archived: Vec<Id>,
    /// The completed Tasks left active, with their reasons.
    pub skipped: Vec<TaskArchiveSkip>,
}

/// The Group a delete ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupDeleteResult {
    /// The Group.
    pub group: Id,
    /// Always true.
    pub deleted: bool,
    /// The User who asked.
    pub user: Id,
}

/// The Task a create or promote made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskCreateResult {
    /// The Task.
    pub task: Id,
    /// The Message that carries the Task's card.
    pub message: Id,
    /// Its state.
    pub state: TaskState,
}

/// What a `task_promote` answered: a new Task, or the one already there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum TaskPromoteResult {
    /// The Task the command created.
    Created(TaskCreateResult),
    /// The Task the Message already carries.
    Existing(Box<crate::state::TaskView>),
}

/// The Task an update changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskUpdateResult {
    /// The Task.
    pub task: Id,
}

/// The Task a state change ended at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskStateResult {
    /// The Task.
    pub task: Id,
    /// Its new state.
    pub state: TaskState,
}

/// The Board a write names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardResult {
    /// The Board.
    pub board: Id,
}

/// Pages and Files in one Board's Library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardLibraryResult {
    /// The Pages the reader can open.
    pub pages: Vec<neha::surface::PageSummary>,
    /// The Files in this Board.
    pub files: Vec<neha::surface::FileSummary>,
    /// The caller's pins among the currently readable Pages and Files.
    #[serde(default)]
    pub pins: Vec<neha::surface::LibraryPinKey>,
    /// The cursor for the next page of regular (unpinned) Pages, when more
    /// exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_pages_cursor: Option<neha::surface::LibraryPageCursor>,
    /// The cursor for the next page of regular (unpinned) Files, when more
    /// exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_files_cursor: Option<Seq>,
}

/// The kind of Container a Bot's run token is bound to.
///
/// A one-to-one Chat is not a Container here: the Bot CLI's Board, Task, and
/// Thread pull commands refuse it so a probe cannot tell a Chat from a Chat
/// that does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotContainerKind {
    /// A Group, whose Tasks and Threads the Bot may pull.
    Group,
    /// A standalone Board, which is its own Container.
    Board,
}

/// The one Canvas a Bot pull returns, without the writer's identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotCanvas {
    /// The revision the Canvas was saved as; it starts at 1.
    pub revision: u64,
    /// The Markdown content; an empty string is a cleared Canvas.
    pub content: String,
    /// When the save was recorded.
    pub updated_at: Timestamp,
}

/// The Board or Group a Bot's run token reads with `neha board read`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotBoardReadResult {
    /// Whether the token's Container is a Group or a standalone Board.
    pub container: BotContainerKind,
    /// The Container's identifier.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// A one-line description of what it is for; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    /// The User who owns it.
    pub owner: Id,
    /// Whether the Board or Group is archived.
    pub archived: bool,
    /// Its Canvas, unless the caller left it out or it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas: Option<BotCanvas>,
    /// The Pages and Files the acting User can read in this Container.
    pub library: BoardLibraryResult,
}

/// One Task as a Bot's pull sees it.
///
/// It carries the deterministic fields a collaborator needs to decide what to
/// pull next; the Root Message's body stays in the Thread, which
/// `neha task get` reads on demand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub struct BotTaskView {
    /// The Task.
    pub task: Id,
    /// The Group or standalone Board that owns it.
    pub group: Id,
    /// The Thread it belongs to.
    pub thread: Id,
    /// An optional short human-readable title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// The User it belongs to.
    pub owner: Id,
    /// Its lifecycle state.
    pub state: TaskState,
    /// A named Bot, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee: Option<Id>,
    /// The Bot working it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub claimed_by: Option<Id>,
    /// The labels a Board matches.
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    pub needs: Vec<Id>,
    /// When it was created.
    pub created: Timestamp,
    /// Why the Task is in its current state, when the transition gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state_reason: Option<String>,
}

/// The Tasks one Container holds, as a Bot's `neha task list` reads them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTaskListResult {
    /// The Tasks, newest work first bounded by the pull limit.
    pub tasks: Vec<BotTaskView>,
    /// How many Tasks the Container holds in total.
    pub total: u64,
}

/// One Task and the tail of its Thread, as `neha task get` reads them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTaskReadResult {
    /// The Task.
    pub task: BotTaskView,
    /// The Thread's newest Messages, oldest first.
    pub messages: Vec<crate::state::MessageView>,
    /// Whether the answer dropped older Messages to stay bounded.
    #[serde(default)]
    pub truncated: bool,
}

/// The tail of one Thread, as `neha thread read` reads it in a Bot's shell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotThreadReadResult {
    /// The Thread that was read.
    pub thread: Id,
    /// Its newest Messages, oldest first.
    pub messages: Vec<crate::state::MessageView>,
    /// Whether the answer dropped older Messages to stay bounded.
    #[serde(default)]
    pub truncated: bool,
}

/// One Thread as a Bot's `neha thread list` reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotThreadSummary {
    /// The Thread's identifier, which is its Root Message.
    pub thread: Id,
    /// The Root Message's bounded preview.
    pub preview: String,
    /// How many replies the Thread holds.
    pub reply_count: u32,
    /// When the Thread last received a Message.
    pub last_activity: Timestamp,
    /// The cursor of the Thread's last Message.
    pub last_activity_seq: i64,
    /// The Root Message's writer kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author_kind: Option<String>,
    /// The Root Message's writer display name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author_name: Option<String>,
    /// When the Root Message was recorded, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub created: Option<Timestamp>,
    /// The Task whose work log this Thread is, when one names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task: Option<Id>,
    /// That Task's live state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_state: Option<TaskState>,
    /// That Task's live title, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_title: Option<String>,
}

/// The Threads one Container holds, as a Bot's `neha thread list` reads them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotThreadListResult {
    /// The Threads, most recently active first.
    pub threads: Vec<BotThreadSummary>,
    /// Whether older Threads exist beyond this page.
    pub has_more: bool,
    /// The cursor to pass as `before_seq` for the next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_before_seq: Option<i64>,
}

/// The File removed from one Board's Library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardFileDeleteResult {
    /// The Board.
    pub board: Id,
    /// The removed File.
    pub file: Id,
}

/// The Canvas a save recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupCanvasSaveResult {
    /// The saved Canvas.
    #[serde(flatten)]
    pub canvas: crate::state::CanvasView,
    /// The User who saved it.
    pub user: Id,
}

/// The Chat a `chat_open` returned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatOpenResult {
    /// The caller's Chat with the Bot.
    pub chat: ChatView,
    /// The Chat's complete work progress, when it holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan: Option<crate::state::WorkPlan>,
    /// The User who asked.
    pub user: Id,
    /// Whether this command created the Chat.
    pub created: bool,
}

/// The Page a write changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PageWriteResult {
    /// The changed Page.
    #[serde(flatten)]
    pub page: PageView,
    /// The User who asked.
    pub user: Id,
}

/// The caller's pin choice for one Library item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct LibraryPinSetResult {
    /// The User who asked.
    pub user: Id,
    /// The Bot or Board whose Library holds the item.
    pub scope: Id,
    /// Whether the item is a File or a Page.
    pub item_kind: neha::surface::LibraryPinKind,
    /// The pinned File or Page.
    pub item_id: Id,
    /// Whether the item is now pinned.
    pub pinned: bool,
}

/// The Page a delete removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PageDeleteResult {
    /// The removed Page.
    pub page: Id,
    /// The User who asked.
    pub user: Id,
}
