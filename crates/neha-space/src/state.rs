//! The in-process projection of the record.
//!
//! A Space rebuilds this state by replaying its record. Commands append
//! events, then apply the same events to keep the projection current.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;
use ts_rs::TS;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngExt as _;

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{
    ActionStatus, ApprovalReason, ApprovalScope, Author, BotAccess, CardData, Caution,
    ComputerSharing, Event, EventData, GroupBotSubscription, GroupMemberRef, GroupRole, McpScope,
    McpTransport, NotificationScope, PageAccess, PlanEntry, QuestionDecision, QuestionInput,
    RuleEffect, RunReply, RunResumeReason, RunWaitReason, ScreenControlAction, SkillLibrary,
    TakeoverAnswer,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind};
use neha_loop::tools;
use serde::{Deserialize, Serialize};

pub use neha::record::RunStatus;
/// A File, as the projection holds it and a client reads it.
pub use neha::surface::FileSummary as FileView;
/// A Page, as the projection holds it and a client reads it.
pub use neha::surface::{PageSummary as PageSummaryView, PageView};
pub use standing::{StandingWorkFireView, StandingWorkView};

use crate::model::Usage;
use crate::store::Projection;

#[cfg(test)]
use neha::record::FULL_ACCESS_CONSENT_VERSION;

mod approvals;
mod board;
pub(crate) use board::forms_cycle;
mod bots;
mod chats;
mod computers;
mod groups;
mod mcp;
mod memory;
mod pages;
mod plugins;
mod providers;
mod questions;
mod runs;
mod skills;
mod standing;
mod users;
mod vault;
pub(crate) use providers::{LEGACY_THINKING_LEVELS, legacy_thinking_levels};
/// A person in the Space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct UserView {
    /// The account identifier.
    pub id: Id,
    /// The display name.
    pub display_name: String,
    /// The role the User holds in this Space.
    pub role: neha::role::Role,
    /// Whether the User turned on an Authenticator, which a sign-in asks
    /// for after the password.
    #[serde(default)]
    pub authenticator: bool,
}

impl UserView {
    /// Whether this User administers the Space.
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        self.role.administers()
    }
}

/// A client signed in as a User, as the caller reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct SessionView {
    /// The session's identifier.
    pub id: Id,
    /// The kind of client that signed in: a browser, the CLI, or an older
    /// client whose kind was not recorded.
    pub kind: String,
    /// The name the client gave itself; empty when it gave none.
    pub name: String,
    /// When the client signed in.
    pub created_at: i64,
    /// When the client last used its session.
    pub last_seen: i64,
    /// Whether this is the caller's own session.
    pub current: bool,
}

/// An invitation that still admits one User.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct InvitationView {
    /// The invitation identifier.
    pub id: Id,
    /// The label the maker gave it, or empty.
    pub label: String,
    /// When it was made.
    pub created_at: neha::time::Timestamp,
    /// When it stops working.
    pub expires_at: neha::time::Timestamp,
}

/// The invitation a create answered with, and the secret it showed once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct CreatedInvitation {
    /// The invitation.
    pub invitation: InvitationView,
    /// The secret its link carries; present only in the answer that made the
    /// invitation, never in a recorded retry.
    #[ts(optional)]
    pub secret: Option<String>,
}

/// A Provider connected to the Space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ProviderView {
    /// The Provider identifier.
    pub id: Id,
    /// The protocol it speaks.
    pub protocol: String,
    /// Its base address.
    pub base_url: String,
    /// The catalog vendor it came from, when it had a preset.
    #[serde(default)]
    pub vendor: Option<String>,
}

/// A Model the Space offers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ModelView {
    /// The Model identifier.
    pub id: Id,
    /// The Provider that offers it.
    pub provider: Id,
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think before it answers.
    pub thinks: bool,
    /// Whether it can call tools.
    #[serde(default = "true_capability")]
    pub tools: bool,
    /// The value each thinking level sends to the Provider API, when the
    /// record holds a mapping.
    ///
    /// A legacy record is resolved on replay, so this is filled whenever the
    /// Model can think. A reader that does not know the field still reads
    /// `thinking_levels` below.
    #[serde(default)]
    pub thinking: Option<neha::surface::Thinking>,
    /// The accepted thinking levels for a reader written before `thinking`.
    ///
    /// Empty means every level to such a reader, so it is filled only when the
    /// mapping does not accept every one of the old levels.
    #[serde(default)]
    pub thinking_levels: Vec<neha::surface::ThinkingLevel>,
    /// Whether it is the Space's default.
    pub is_default: bool,
}

/// Models recorded before tools were a capability could call them.
const fn true_capability() -> bool {
    true
}

/// Records written before a Bot carried its creation time read as old.
fn unix_epoch() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

/// Records written before Run usage carried a cursor read as unchanged.
const fn seq_zero() -> Seq {
    Seq::ZERO
}

impl ModelView {
    /// The thinking levels this Model accepts, cheapest first.
    ///
    /// A Model that cannot think accepts none. A Model with a mapping accepts
    /// exactly the levels it lists; a record written before mappings existed
    /// falls back to its legacy list, or to the five levels of its time when it
    /// lists none.
    #[must_use]
    pub fn accepted_thinking(&self) -> Vec<neha::surface::ThinkingLevel> {
        if !self.thinks {
            return Vec::new();
        }
        let mut levels = if let Some(thinking) = &self.thinking {
            thinking.levels()
        } else if self.thinking_levels.is_empty() {
            LEGACY_THINKING_LEVELS.to_vec()
        } else {
            self.thinking_levels.clone()
        };
        // The old levels keep their order; sorting keeps the cheapest first and
        // makes the closest-level choice prefer the cheaper of two ties.
        levels.sort_unstable();
        levels.dedup();
        levels
    }
}

/// A Bot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct BotView {
    /// The Bot identifier.
    pub id: Id,
    /// The User who owns it.
    pub owner: Id,
    /// Who else may use it.
    ///
    /// A reader that predates the field reads a Bot as its owner's alone.
    #[serde(default)]
    pub access: BotAccess,
    /// Whether its owner lets it manage the owner's Bots and Groups.
    #[serde(default)]
    pub manage_bots: bool,
    /// Its name.
    pub name: String,
    /// Its Computer.
    pub computer: Id,
    /// Its Chat with the owner.
    pub chat: Id,
    /// When the record created it.
    ///
    /// A reader that predates the field ignores it; a search names it as the
    /// time a Bot matched.
    #[serde(default = "unix_epoch")]
    pub created: Timestamp,
    /// Whether it may write outside its Workspace fence.
    #[serde(default)]
    pub full_access: bool,
    /// Extra folders outside its Workspace it may write.
    #[serde(default)]
    pub grants: Vec<String>,
    /// Its thinking level; absent uses the Space's default.
    #[serde(default)]
    pub thinking: Option<neha::surface::ThinkingLevel>,
    /// Its Model; absent uses the Space's default.
    #[serde(default)]
    pub model: Option<Id>,
    /// The name of the Model it chose, kept when that Model goes away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// The skills its owner enabled for it.
    #[serde(default)]
    pub skills: Vec<Id>,
    /// The MCP servers its owner enabled for it.
    #[serde(default)]
    pub mcps: Vec<Id>,
    /// The picture the User chose, if any; absent leaves it to the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<neha::surface::BotPicture>,
    /// How it answers unaddressed Group Messages.
    #[serde(default)]
    pub response_mode: neha::surface::BotResponseMode,
    /// Model usage aggregated from the Runs the record still retains.
    #[serde(default)]
    pub usage: BotUsage,
}

/// A Bot's Model usage across retained Runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct BotUsage {
    /// Usage from every retained Run that has started.
    pub total: Usage,
    /// Usage from Runs that started in the last seven days.
    pub last_7_days: Usage,
    /// Usage from Runs that started in the last thirty days.
    pub last_30_days: Usage,
    /// The earliest retained Run start for this Bot, when it has one.
    #[serde(default)]
    pub since: Option<Timestamp>,
}

/// An MCP server a Space or a User connected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpServerView {
    /// The server.
    pub server: Id,
    /// Its name, unique in the Space.
    pub name: String,
    /// The address it speaks Streamable HTTP at, when it is an HTTP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The executable it launches, when it is a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A stdio server's arguments, with `${PLUGIN_ROOT}` and `${PLUGIN_DATA}`
    /// left for the launch to expand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// A stdio server's environment, with the placeholders left for the launch
    /// to expand.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// A stdio server's working directory under its root, `/`-separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether a stdio server's working directory hangs from the plugin data
    /// directory rather than the plugin root.
    #[serde(default)]
    pub data_cwd: bool,
    /// Where its credential belongs.
    pub scope: McpScope,
    /// The User it belongs to, when its scope is one User's.
    pub user: Option<Id>,
    /// The account that connected it.
    pub by: Id,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Id>,
    /// The fixed headers the package configures.
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    /// The cursor of `mcp.server.added`.
    pub seq: Seq,
}

impl McpServerView {
    /// Returns how the Space reaches this server: over Streamable HTTP, or by
    /// launching the package's executable as a subprocess.
    #[must_use]
    pub fn transport(&self) -> McpTransport {
        if self.command.is_some() {
            McpTransport::Stdio
        } else {
            McpTransport::StreamableHttp
        }
    }

    /// Returns the launch configuration, when this is a stdio server.
    #[must_use]
    pub fn stdio(&self) -> Option<neha::record::StdioServer> {
        self.command
            .as_ref()
            .map(|command| neha::record::StdioServer {
                command: command.clone(),
                args: self.args.clone(),
                env: self.env.clone(),
                cwd: self.cwd.clone(),
                data_cwd: self.data_cwd,
            })
    }
}

/// The most MCP servers one Space connects.
pub const MAX_MCP_SERVERS: usize = 64;

/// What a removed MCP server was, for finishing its cleanup by server id.
///
/// The record keeps the event that removed the server, but a retry can name
/// only the server: it carries a new command id, so it cannot replay the
/// command that removed it. This is what the projection keeps about the server
/// that left, so finishing its cleanup reads no page of the record.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovedMcpView {
    /// The name its removal answered with.
    pub name: String,
    /// The scope the server was connected under.
    pub scope: McpScope,
    /// The User the server belonged to, when it was one User's.
    pub user: Option<Id>,
}

/// An installed package.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginView {
    /// The package.
    pub plugin: Id,
    /// Its name from `plugin.json`.
    pub name: String,
    /// Its version from `plugin.json`, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The digest of the package's bytes.
    pub digest: String,
    /// The commit it was fetched at, when it came from a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The source it came from.
    pub source: String,
    /// Whether the Space offers it.
    pub enabled: bool,
    /// The MCP servers it brought.
    pub servers: Vec<Id>,
    /// The skills it brought.
    pub skills: Vec<Id>,
    /// The parts the install skipped, one line each.
    #[serde(default)]
    pub skipped: Vec<String>,
    /// The cursor of `plugin.installed`.
    pub seq: Seq,
}

/// A skill in a library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillView {
    /// The skill.
    pub id: Id,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// Its name, as the Agent Skills frontmatter spells it.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
    /// The body of its `SKILL.md`, without the frontmatter.
    pub body: String,
    /// The scripts it carries, each stored in the File store by digest.
    pub scripts: Vec<neha::record::SkillScript>,
    /// The User who added it.
    pub by: Id,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Id>,
    /// The cursor of `skill.added`.
    pub seq: Seq,
}

/// A Computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ComputerView {
    /// The Computer identifier.
    pub id: Id,
    /// The User who owns it.
    pub owner: Id,
    /// `local` or `hosted`.
    pub kind: String,
    /// Whether its channel is up.
    pub online: bool,
    /// The Computer's workspace directory.
    pub workspace: String,
    /// Its name for its owner.
    pub name: String,
    /// Who may use it.
    pub sharing: ComputerSharing,
    /// Whether it is its owner's Space Computer.
    pub space: bool,
    /// Whether the Chat offers this Computer's screen.
    ///
    /// Only a worker-backed Hosted Computer has one: a Computer the Space runs
    /// in its own process has no display, and a Local Computer has no screen
    /// yet. A machine will declare its screen at its greeting, as it declares
    /// the access capabilities its runtime serves. The projection leaves this
    /// false; the view overlays this Space's deployment, as it overlays the
    /// access a machine declares.
    #[serde(default)]
    pub screen: bool,
    /// Whether a worker-backed Desktop is asleep.
    #[serde(default)]
    pub asleep: bool,
    /// Whether a worker-backed Desktop is starting.
    #[serde(default)]
    pub starting: bool,
    /// Whether its owner may grant it folders and name a run's directory.
    ///
    /// A real Computer declares this in its channel greeting; the projection
    /// keeps the broad default and [`crate::commands`] overlays what the
    /// machine said.
    #[serde(default = "true_capability")]
    pub supports_grants: bool,
    /// Whether its owner may turn a Bot's full access on.
    #[serde(default = "true_capability")]
    pub supports_full_access: bool,
    /// Whether its machine sandboxes runs; absent until it greets the Space.
    ///
    /// `Some(false)` marks a runtime with no OS fence (an opted-in Windows
    /// Local Computer); `None` means this Space process has not seen the
    /// machine's handshake yet, so a client must not assume either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandboxed: Option<bool>,
}

/// The live state of a Chat, projected from its runs.
///
/// The state is not recorded. A replay of the same events projects the same
/// state again, so a snapshot and a client that followed the events agree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum ChatStatus {
    /// The Chat has no run to follow.
    #[default]
    Idle,
    /// A run is queued or running.
    Working,
    /// A run waits for its acting User to allow or deny an action.
    Waiting,
    /// The Chat's latest run failed.
    Failed,
}

/// The plan entries one recorded call asked for, when the call is the loop's
/// plan tool and its arguments hold a valid plan.
///
/// A plan write is the answer to that call: a write for a refused call, or one
/// whose list its arguments do not name, is no plan the loop could have run.
fn requested_plan(call: &neha::record::RecordedCall) -> Option<Vec<PlanEntry>> {
    if call.server.is_some() || call.refused.is_some() {
        return None;
    }
    let arguments = serde_json::to_string(&call.arguments).ok()?;
    match tools::parse(&call.tool, &arguments).ok()? {
        tools::Call::Plan(plan) => Some(plan.entries),
        _ => None,
    }
}

/// How far one Run's plan has come.
///
/// The Chat list carries it for the Run a Chat works on, so a page that opens
/// after the plan was written shows the progress its list row names without
/// reading the Run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct PlanProgress {
    /// How many entries are done.
    pub done: usize,
    /// How many entries the plan holds.
    pub total: usize,
}

/// A Chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ChatView {
    /// The Chat identifier.
    pub id: Id,
    /// The User who owns the Chat.
    pub owner: Id,
    /// The Bot the Chat is with.
    pub bot: Id,
    /// The Chat's live state, projected from its runs.
    ///
    /// A record written before the state existed reads as [`ChatStatus::Idle`]
    /// until a run event projects it.
    #[serde(default)]
    pub status: ChatStatus,
    /// The run the state follows: the oldest waiting run while the Chat waits,
    /// or the oldest queued or running run while it works.
    ///
    /// An idle or failed Chat follows no run.
    #[serde(default)]
    pub active_run: Option<Id>,
    /// How far the plan of the followed run has come, when it holds one.
    ///
    /// A ChatView from an older Space has no plan, and the Chat list shows
    /// only the run's state.
    #[serde(default)]
    pub plan: Option<PlanProgress>,
    /// Why the followed run stands aside, when it does: its screen is held by
    /// a User, or it asked the User to take control.
    ///
    /// A run waiting for an approval names none: the approval list carries
    /// its card. A ChatView from an older Space has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<RunWaitView>,
}

/// A User or Bot member of a Group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct GroupMemberView {
    /// The member.
    pub member: GroupMemberRef,
    /// The User who added a Bot; absent for the Group Owner and User members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<Id>,
    /// The role the member holds in the Group.
    #[serde(default = "default_group_role")]
    #[ts(as = "Option<GroupRole>")]
    #[ts(optional)]
    pub role: GroupRole,
    /// How a Bot answers new Messages; absent for a User.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subscription: Option<GroupBotSubscription>,
}

fn default_group_role() -> GroupRole {
    GroupRole::Read
}

/// One Run a Group displays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct GroupRunSummary {
    /// The Run.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Run's state.
    pub status: RunStatus,
    /// The Run's plan progress, when it holds a plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanProgress>,
}

/// A Group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct GroupView {
    /// The Group identifier.
    pub id: Id,
    /// The Group Owner.
    pub owner: Id,
    /// The Group's name.
    pub name: String,
    /// When the record created it.
    #[serde(default = "unix_epoch")]
    pub created: Timestamp,
    /// The Group's members in record order.
    pub members: Vec<GroupMemberView>,
    /// The role every User in the Space holds; absent for a private Group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub everyone: Option<GroupRole>,
    /// The Group's projected state.
    #[serde(default)]
    pub status: ChatStatus,
    /// The Runs the Group currently follows.
    #[serde(default)]
    pub active_runs: Vec<GroupRunSummary>,
    /// Bots that were deleted after writing in this Group.
    #[serde(default)]
    pub deleted_bots: Vec<BotTombstone>,
    /// The Board this Group's Tasks use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board_id: Option<Id>,
}

impl GroupView {
    /// Whether every User in the Space may read the Group.
    #[must_use]
    pub fn public(&self) -> bool {
        self.everyone
            .is_some_and(|role| role.includes(GroupRole::Read))
    }
}

impl State {
    /// Settles Tasks whose last Run ended before the Space restarted.
    pub fn reconcile_board_tasks(&mut self) {
        let tasks = self
            .tasks
            .values()
            .filter_map(|task| task.active_run.map(|run| (task.task, run)))
            .collect::<Vec<_>>();
        for (task, run) in tasks {
            let Some(run) = self.runs.get(&run) else {
                if let Some(task) = self.tasks.get_mut(&task) {
                    task.state = neha::record::TaskState::Ready;
                    task.active_run = None;
                    task.claimed_by = None;
                }
                continue;
            };
            if !matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            ) {
                let status = run.status;
                board::apply_run_finished(self, run.id, status);
            }
        }
    }
}

/// One Task's projected state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub struct TaskView {
    /// The Task.
    pub task: Id,
    /// The Group.
    pub group: Id,
    /// The Message that heads its Thread.
    pub root_message: Id,
    /// The Thread it belongs to.
    pub thread: Id,
    /// The User it belongs to.
    pub owner: Id,
    /// A named Bot, when it names one.
    pub assignee: Option<Id>,
    /// The labels a Board matches.
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    pub needs: Vec<Id>,
    /// Its lifecycle state.
    pub state: neha::record::TaskState,
    /// The Run working it.
    pub active_run: Option<Id>,
    /// The Bot working it.
    pub claimed_by: Option<Id>,
    /// When it was created.
    pub created: Timestamp,
    /// The record position that last changed it.
    pub changed_seq: Seq,
}

/// One Board's projected state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub struct BoardView {
    /// The Board.
    pub board: Id,
    /// Its owner.
    pub owner: Id,
    /// Its name.
    pub name: String,
    /// The Bots that may claim its Tasks.
    pub claimants: Vec<Id>,
    /// The labels its Tasks match.
    pub tags: Vec<String>,
    /// When it was created.
    pub created: Timestamp,
}

/// The latest reply a Thread shows in its list row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ThreadReplyView {
    /// Who wrote it.
    pub author: Author,
    /// Its first line, bounded for the list.
    pub preview: String,
    /// The Card kind it carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// The File it carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// When the Space recorded it.
    pub at: Timestamp,
    /// Its cursor.
    pub seq: Seq,
}

/// One Thread of a Group: its Root Message and the replies under it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ThreadView {
    /// The Root Message, which is the Thread's identifier.
    pub id: Id,
    /// The Group it belongs to.
    pub chat: Id,
    /// Who wrote the Root Message.
    pub author: Author,
    /// The Root Message's first line, bounded for the list.
    pub preview: String,
    /// The Card kind the Root Message carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// The File the Root Message carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// When the Space recorded the Root Message.
    pub created: Timestamp,
    /// The Root Message's cursor.
    pub created_seq: Seq,
    /// How many replies the Thread holds.
    pub reply_count: u32,
    /// The latest reply, when the Thread has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<ThreadReplyView>,
    /// Everyone who wrote in the Thread, in first-speech order.
    pub participants: Vec<Author>,
    /// When the Thread last received a Message.
    pub last_activity: Timestamp,
    /// The cursor of the Thread's last Message.
    pub last_activity_seq: Seq,
}

/// A Thread with the state its Runs project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ThreadSummary {
    /// The Thread.
    pub thread: ThreadView,
    /// Waiting, Working, Failed, or Idle as the Thread's Runs stand.
    pub status: ChatStatus,
}

/// A deleted Bot whose Group Messages remain readable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct BotTombstone {
    /// The deleted Bot.
    pub bot: Id,
    /// The name the Bot had when it was deleted.
    pub name: String,
}

/// A Conversation a client can open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConversationView {
    /// A one-to-one Chat.
    Chat(ChatView),
    /// A Group.
    Group(GroupView),
}

impl ConversationView {
    /// Returns the Chat or Group identifier.
    #[must_use]
    pub const fn id(&self) -> Id {
        match self {
            Self::Chat(chat) => chat.id,
            Self::Group(group) => group.id,
        }
    }
}

/// A Message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct MessageView {
    /// The Message identifier.
    pub id: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Who wrote it.
    pub author: Author,
    /// The User a Bot acts for.
    pub acting: Option<Id>,
    /// Its text.
    pub text: String,
    /// The File it carries.
    pub file: Option<Id>,
    /// The Card it shows after its text, when a tool's answer carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardData>,
    /// When the Space recorded it.
    pub at: Timestamp,
    /// Its cursor.
    pub seq: Seq,
    /// The run it belongs to, when it is part of one.
    pub run: Option<Id>,
    /// Every run this Message started.
    #[serde(default)]
    pub runs: Vec<Id>,
    /// The members this Message explicitly addresses.
    #[serde(default)]
    pub mentions: Vec<Id>,
    /// Whether the structured address names every Bot.
    #[serde(default)]
    pub all_bots: bool,
    /// The Thread's Root Message; absent in a Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Message this one replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
    /// The handoff chain, when this Bot Message requests another Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<neha::record::Handoff>,
    /// Whether this is the Message the Chat's current compaction ends at.
    ///
    /// A Chat reads every Message; only the one at the boundary is marked, so
    /// a client can show where the summary starts. It is optional in the
    /// generated client type so an older client's fixture reads it as absent,
    /// which means false.
    #[serde(default)]
    #[ts(optional)]
    pub compacted: Option<bool>,
    /// The summary that stands in for the compacted span this Message ends.
    ///
    /// Only the boundary Message carries it. A reader that knows the field
    /// can show the summary; one that does not ignores it and still reads
    /// every original Message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compacted_summary: Option<String>,
}

/// The current compaction boundary of one Chat.
///
/// The record keeps every Message; the boundary says which span a Bot's
/// summary stands in for, so a later request projects the summary and the
/// text after the cut instead of the whole conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionView {
    /// The Chat the boundary belongs to.
    pub chat: Id,
    /// The Group Thread the boundary belongs to; absent for a Chat.
    pub thread: Option<Id>,
    /// The Bot that wrote the summary.
    pub bot: Id,
    /// The cursor of the last Message the summary covers.
    pub up_to_seq: Seq,
    /// The summary the Model reads in place of the span.
    pub summary: String,
    /// The cursor of the event that set the boundary.
    pub seq: Seq,
}

/// One completed step of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct StepView {
    /// The step number, starting at one.
    pub index: u32,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// How many tool calls the step requested.
    pub tool_calls: u32,
    /// The calls the step did not run, with what the Model read in place of
    /// their results.
    ///
    /// A resumed step records a call it no longer runs this way, so a replay
    /// keeps the same conversation. It is not part of the wire view.
    #[serde(skip)]
    pub skipped: Vec<neha::record::SkippedCall>,
}

/// One action of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ActionView {
    /// The action identifier.
    pub id: Id,
    /// The step that requested it.
    pub step: u32,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments. A refused call keeps them malformed, so the value
    /// is not always an object.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// The MCP server the action called, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill a `run_skill_script` action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The digest of the script's bytes the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// Whether an `ActionFinished` event recorded this action.
    #[serde(skip)]
    pub finished: bool,
    /// How the action ended; unknown until it finishes.
    pub status: ActionStatus,
    /// The text the Model reads.
    pub output: String,
    /// Structured shell output, used by Standing Work fingerprints.
    #[serde(skip)]
    pub shell: Option<Box<neha_computer::ShellOutput>>,
    /// Whether the output dropped bytes.
    pub truncated: bool,
    /// How many bytes the output dropped.
    pub omitted_bytes: u64,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The SHA-256 of the picture the action made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// The access a run's actions carry, fixed when it starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessView {
    /// Whether full access was on when the run started.
    pub full_access: bool,
    /// The folders the owner had granted when the run started.
    pub grants: Vec<String>,
    /// Whether the run's directory was recorded as a write root for it.
    ///
    /// A record written before the marker existed has it false: the directory
    /// is not widened into a write root on restore, and the run is refused
    /// with a message that asks for the message to be sent again.
    #[serde(default)]
    pub cwd_writable: bool,
}

/// Why a run stands aside, as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct RunWaitView {
    /// Why it stands aside.
    pub reason: RunWaitReason,
    /// For a takeover request: what the User should do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// What the User answered a takeover request, when they answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<TakeoverAnswer>,
    /// For a takeover request: its identity, which an answer names.
    ///
    /// A request keeps one identity until it is answered or the Space
    /// restarts the wait; a record written before requests had one has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
}

/// The sentence a run reads on its first request after a User gave the screen
/// back.
///
/// It asks the Bot to observe the screen again, because the User changed what
/// is on it while holding the keyboard and mouse.
pub const AFTER_CONTROL_NOTE: &str =
    "The User has finished using the screen; take a fresh screenshot before continuing.";

/// The sentence a run reads on its first request after its acting User could
/// not take over.
pub const TAKEOVER_DECLINED_NOTE: &str =
    "The User cannot take over now; continue without them and try another way if you can.";

/// A run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct RunView {
    /// The run identifier.
    pub id: Id,
    /// The Chat it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The command that started it.
    pub command: Id,
    /// Whether this Run settles the command that queued it.
    #[serde(skip)]
    pub settles_command: bool,
    /// Whether an empty final reply is a silent success.
    #[serde(skip)]
    pub allow_silent: bool,
    /// Where the run came from.
    #[serde(default)]
    pub origin: neha::record::RunOrigin,
    /// The Standing Work that owns this run, when it has one.
    #[serde(skip)]
    pub standing_work: Option<Id>,
    /// Whether this is a quiet Watcher check, absent from Chat state and roster.
    #[serde(default)]
    pub quiet: bool,
    /// The exact Watcher command captured when this quiet check was queued.
    #[serde(skip)]
    pub standing_command: Option<String>,
    /// The Watcher interval captured with that command.
    #[serde(skip)]
    pub standing_interval: Option<u64>,
    /// The configuration generation that dispatched this check.
    #[serde(skip)]
    pub standing_generation: Option<u64>,
    /// The original Standing Work occurrence this run serves.
    #[serde(skip)]
    pub standing_scheduled_at: Option<Timestamp>,
    /// Whether Run now requested this run.
    #[serde(skip)]
    pub standing_manual: bool,
    /// The Space-assembled Standing Work context, kept for replay.
    #[serde(skip)]
    pub standing_instruction: Option<String>,
    /// The creating session's IANA time zone.
    #[serde(skip)]
    pub session_time_zone: Option<String>,
    /// The wall-clock deadline chosen for this run's origin.
    #[serde(skip)]
    pub budget_deadline: Option<Timestamp>,
    /// The Message that started it.
    pub message: Id,
    /// The cursor of the event that queued it.
    pub seq: Seq,
    /// The cursor of the event that started it, when it started.
    #[serde(skip)]
    pub started: Option<Seq>,
    /// The event time of the start, when it started.
    #[serde(skip)]
    pub started_at: Option<Timestamp>,
    /// Its status.
    pub status: RunStatus,
    /// The Bot's reply Message, when it succeeded.
    pub reply: Option<Id>,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// The last event that changed this Run's authoritative usage total.
    #[serde(default = "seq_zero")]
    pub usage_seq: Seq,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The approval the run waits on, while it is undecided.
    pub approval: Option<Id>,
    /// The credential request the run waits to resume from, while its entry is
    /// saved and its tool call not yet answered.
    pub vault_request: Option<Id>,
    /// The Question the run waits on, while it is undecided.
    #[serde(default)]
    pub question: Option<Id>,
    /// The directory the run works in, when it named one.
    pub cwd: Option<String>,
    /// Whether the User named that directory for this run, which makes it a
    /// write root for this run alone.
    ///
    /// A record written before the marker existed cannot tell, so it is false
    /// and a restore refuses the run instead of widening its directory into a
    /// write root. It is not part of the wire view.
    #[serde(skip)]
    pub cwd_writable: bool,
    /// A write folder allowed for the next action: the action an answered
    /// grant approval resumed, whether or not the answer also lasts.
    pub once_grant: Option<String>,
    /// The Computer the run started on, from the projection's replay.
    ///
    /// A move after the start does not change it: the run keeps the Computer
    /// it began on. It is not part of the wire view.
    #[serde(skip)]
    pub computer: Option<Id>,
    /// The access the run's actions carry, fixed when it started.
    ///
    /// A change to the Bot's access after the start applies to the next run,
    /// not this one. A record written before the event existed has none, and
    /// the Bot's current access answers for it. It is not part of the wire
    /// view.
    #[serde(skip)]
    pub access: Option<AccessView>,
    /// The completed steps, in order.
    pub steps: Vec<StepView>,
    /// The actions, in order.
    pub actions: Vec<ActionView>,
    /// The plan the Run holds now, oldest line first; empty when it wrote none
    /// or cleared it.
    #[serde(default)]
    pub plan: Vec<PlanEntry>,
    /// Why the run stands aside, when it does.
    ///
    /// It is a wait of the live state rather than authority: a run with no
    /// wait reads as absent, and a later wait replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<RunWaitView>,
}

/// An action a run waits to run until its acting User answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ApprovalView {
    /// The approval.
    pub approval: Id,
    /// The run that waits.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Computer the run works on.
    pub computer: Id,
    /// The Chat.
    pub chat: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The action that waits.
    pub action: Id,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The step.
    pub step: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments the action runs with.
    #[ts(type = "Record<string, unknown>")]
    pub arguments: serde_json::Value,
    /// A short text a User reads.
    pub summary: String,
    /// Why the run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask.
    pub ambiguous: bool,
    /// The rule that asked, when a rule did.
    pub rule: Option<Id>,
    /// What an "Always allow" would allow.
    pub lasting_scope: Option<ApprovalScope>,
    /// The MCP server the action calls, when its tool belongs to one.
    pub server: Option<Id>,
    /// The skill the action runs when its tool is `run_skill_script`.
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    pub script: Option<String>,
    /// The digest of the skill's script the card was made for.
    pub script_sha256: Option<String>,
    /// The folder a grant answer covers, when the reason is a grant.
    pub grant_folder: Option<String>,
    /// The directory the run works in, when it named one.
    pub cwd: Option<String>,
    /// The cautions the User reads before allowing the action.
    pub cautions: Vec<Caution>,
    /// The answer, once the acting User gave one.
    pub decided: Option<bool>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// Whether the request expired without an answer.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub expired: bool,
    /// Whether the waiting reply was made before a User held the screen.
    ///
    /// The resumed step does not run the Computer calls such a reply asked
    /// for; this is live state rebuilt from the card's event.
    #[serde(skip)]
    pub handoff: bool,
    /// The cursor of `approval.requested`.
    pub seq: Seq,
}

/// The Approval fields a Group member may read without answering it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ApprovalAudienceView {
    /// The Approval.
    pub approval: Id,
    /// The Conversation that holds it.
    pub conversation: Id,
    /// The Thread that holds the waiting Run, when its request came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The Bot that asked.
    pub bot: Id,
    /// The Computer the run works on.
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub computer: Id,
    /// The action that waits.
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub action: Id,
    /// The tool the Bot would call.
    pub tool: String,
    /// The arguments the action runs with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>")]
    #[ts(optional)]
    pub arguments: Option<serde_json::Value>,
    /// A short text a User reads.
    #[ts(as = "Option<String>")]
    #[ts(optional)]
    pub summary: String,
    /// Why the run asks.
    #[ts(as = "Option<ApprovalReason>")]
    #[ts(optional)]
    pub reason: ApprovalReason,
    /// The cautions the Space recorded.
    pub cautions: Vec<Caution>,
    /// What an "Always allow" would allow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lasting_scope: Option<ApprovalScope>,
    /// The directory the run works in, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// The User whose answer the Approval waits for.
    pub waiting_on: Id,
    /// The answer, once it was given.
    pub decided: Option<bool>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expires_at: Option<Timestamp>,
    /// Whether the request expired without an answer.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub expired: bool,
    /// Whether this viewer may answer the waiting Approval.
    pub can_answer: bool,
}

/// A lasting rule a User gave a Bot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct RuleView {
    /// The rule.
    pub rule: Id,
    /// The Bot it constrains.
    pub bot: Id,
    /// The User who made it.
    pub user: Id,
    /// Whether matching actions ask or run without asking.
    pub effect: RuleEffect,
    /// The tool name.
    pub tool: String,
    /// The shell command prefix a matching shell action starts with.
    pub command_prefix: Option<String>,
    /// The path prefix a matching file action's path starts with.
    pub path_prefix: Option<String>,
    /// The MCP server whose tool a matching call names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill whose script a matching `run_skill_script` action runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script a matching `run_skill_script` action runs, within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Whether the answer to a first screen use wrote this rule.
    ///
    /// Only such a rule covers a screen action, and the record rebuilds it on
    /// every start, so a rule from before the tag asks again.
    #[serde(default)]
    pub screen: bool,
    /// The cursor of `rule.added`.
    pub seq: Seq,
}

/// One entry of a Bot's memory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct MemoryView {
    /// The entry.
    pub memory: Id,
    /// The Bot whose memory holds it.
    pub bot: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; absent for an owner entry.
    pub scope_id: Option<Id>,
    /// The entry's author: the User for a rule, the Bot for a note.
    pub author: Id,
    /// Whether the author is the Bot.
    pub author_bot: bool,
    /// The User the Bot acted for when it wrote the entry.
    pub acting: Id,
    /// The Message, run, or command that wrote it.
    pub source: Id,
    /// What kind of thing wrote it.
    pub source_kind: MemorySourceKind,
    /// Its text.
    pub text: String,
    /// The cursor of `memory.added`.
    pub seq: Seq,
    /// Whether a later entry replaced it; a replaced entry applies to nothing.
    pub superseded: bool,
    /// The entry that replaced it, when one did.
    pub superseded_by: Option<Id>,
}

impl MemoryView {
    /// Returns whether a User may remove this entry.
    ///
    /// The owner removes any entry; another User removes the entries their
    /// words gave and the notes the Bot wrote while acting for them.
    #[must_use]
    pub fn removable_by(&self, acting: Id, owner: Id) -> bool {
        acting == owner || self.author == acting || (self.author_bot && self.acting == acting)
    }
}

/// One Vault entry of one User.
///
/// The record keeps the entry's metadata; its value sits in the Space's sealed
/// store under the same entry identifier. A view never carries the value.
#[derive(Clone, Debug, PartialEq)]
pub struct VaultView {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub owner: Id,
    /// Its kind.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The Bots that may use it.
    pub bots: VaultBots,
    /// The sealed generation that holds the value the record names, when the
    /// record names one; `None` is an entry written before generations existed,
    /// which has no imported SQLite value.
    pub sealed: Option<Id>,
    /// The cursor of `neha.vault.saved`.
    pub seq: Seq,
}

/// One credential request a Bot made of the acting User.
///
/// The request is the card the User answers: saving the entry marks it `saved`
/// and resumes the run, declining marks it `declined` and fails the run, and
/// the Bot's tool call is answered when the record holds its
/// `neha.vault.answered`.
#[derive(Clone, Debug, PartialEq)]
pub struct VaultRequestView {
    /// The request.
    pub request: Id,
    /// The run that waits for the answer.
    pub run: Id,
    /// The Chat the card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The step the request belongs to.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The kind of entry the Bot asks for.
    pub kind: VaultKind,
    /// The name the entry takes.
    pub name: String,
    /// The text the card's title reads.
    pub label: String,
    /// Why the Bot asks, in words the User reads.
    pub purpose: String,
    /// The entry this request replaces, when the name is taken.
    pub replace: Option<Id>,
    /// Whether the User saved the entry the request asked for.
    pub saved: bool,
    /// Whether the User declined the request.
    pub declined: bool,
    /// Whether the request expired without an answer.
    pub expired: bool,
    /// Whether the Bot's tool call is answered.
    pub answered: bool,
    /// When an unattended run's request expires; absent for an attended run.
    pub expires_at: Option<Timestamp>,
    /// The cursor of `neha.vault.requested`.
    pub seq: Seq,
}

impl VaultRequestView {
    /// Returns whether the User still has to answer the card.
    ///
    /// A request that was saved or declined is decided, and a decided request
    /// is never pending even when its run still waits for the Bot's answer.
    #[must_use]
    pub fn pending(&self) -> bool {
        !self.saved && !self.declined && !self.expired
    }
}

/// One Question a Bot asked the acting User.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct QuestionView {
    /// The Question.
    pub question: Id,
    /// The Bot Message that carries its Card.
    pub message: Id,
    /// The run that waits for the answer.
    pub run: Id,
    /// The Chat the card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The step the request belongs to.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The tool-call identifier.
    pub call: String,
    /// What the User reads and may answer.
    pub input: QuestionInput,
    /// The answer, once the acting User gave one.
    pub decision: Option<QuestionDecision>,
    /// The User Message that carries the answer; absent when skipped or unanswered.
    pub answer: Option<Id>,
    /// Whether the Question expired without an answer.
    pub expired: bool,
    /// Whether the Run ended before the Question was answered.
    #[serde(default)]
    pub closed: bool,
    /// When an unattended run's Question expires; absent for an attended run.
    pub expires_at: Option<Timestamp>,
    /// The cursor of `neha.question.requested`.
    pub seq: Seq,
}

impl QuestionView {
    /// Returns whether the User still has to answer the Question.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.decision.is_none() && !self.expired && !self.closed
    }

    /// Returns the exact text the Model reads for this Question.
    #[must_use]
    pub fn output(&self) -> Option<&str> {
        if self.expired {
            Some("expired")
        } else {
            self.decision.as_ref().and_then(QuestionDecision::output)
        }
    }
}

/// What a Bot's shell may do with its short-lived token.
#[derive(Clone, Debug)]
pub struct BotToken {
    /// The Bot the run works for.
    pub bot: Id,
    /// The Chat the run works in.
    pub chat: Id,
    /// The run.
    pub run: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// When the token stops being accepted.
    pub expires: Instant,
}

/// How long a run token stays accepted without being used.
pub const BOT_TOKEN_TTL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

impl State {
    /// Issues a token bound to one run and its Chat.
    pub fn issue_bot_token(&mut self, binding: BotToken) -> String {
        let mut bytes = [0_u8; 32];
        rand::rng().fill(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        self.bot_tokens
            .insert(token.clone(), BotToken { ..binding });

        token
    }

    /// Issues a token for a run, or none when the run has ended.
    ///
    /// A start and a stop may cross: the stop applies the Run's end and
    /// purges the tokens it finds, so a token minted afterwards would belong
    /// to no run. The check and the mint hold one lock, so either the stop
    /// wins and no token is made, or the token is made and the stop purges it.
    pub fn issue_run_token(&mut self, binding: BotToken) -> Option<String> {
        self.run_accepts_actions(binding.run)
            .then(|| self.issue_bot_token(binding))
    }

    /// Returns whether a run can still act, so a credential is issued for it.
    ///
    /// A run that has not started yet can, because the environment is minted
    /// as it starts; one that succeeded, failed, or was cancelled takes no
    /// action, and neither does one the record lost.
    pub fn run_accepts_actions(&self, run: Id) -> bool {
        self.runs.get(&run).is_some_and(|run| {
            matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            )
        })
    }

    /// Returns the binding of a token that is still valid.
    ///
    /// A token that acts is kept alive: a run's shell may work for longer
    /// than one token lifetime, so each use that passes this check moves the
    /// deadline an hour ahead and a token lapses only after an hour without
    /// one.
    pub fn bot_token(&mut self, token: &str) -> Option<BotToken> {
        let now = Instant::now();
        if self
            .bot_tokens
            .get(token)
            .is_none_or(|entry| entry.expires <= now)
        {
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
}

/// One immutable copy of a Page's content.
#[derive(Clone, Debug, PartialEq)]
pub struct PageVersionView {
    /// The version number.
    pub version: u32,
    /// Its media type.
    pub media_type: String,
    /// Its size in bytes.
    pub size: u64,
    /// Its lowercase hex SHA-256.
    pub sha256: String,
    /// When the record saved it.
    pub at: Timestamp,
    /// The cursor of its save.
    pub seq: Seq,
}

/// A Page and its immutable versions.
#[derive(Clone, Debug, PartialEq)]
pub struct PageRecord {
    /// The Page as clients read it.
    pub view: PageView,
    /// Its versions, by number.
    pub versions: HashMap<u32, PageVersionView>,
}

/// The billed Model calls of one Run, without counting a step summary twice.
#[derive(Debug, Default)]
struct RunUsage {
    total: Usage,
    /// Steps whose billed Model reply is already counted.
    replies: HashSet<u32>,
    /// Older steps that have no recorded reply.
    steps: HashSet<u32>,
}

fn unrecorded_usage(total: Usage, recorded: Usage) -> Usage {
    Usage {
        uncached_input: total.uncached_input.saturating_sub(recorded.uncached_input),
        cache_read: total.cache_read.saturating_sub(recorded.cache_read),
        cache_write: total.cache_write.saturating_sub(recorded.cache_write),
        output: total.output.saturating_sub(recorded.output),
        reasoning: total.reasoning.saturating_sub(recorded.reasoning),
    }
}

/// The Space's record, projected into memory.
#[derive(Debug, Default)]
pub struct State {
    /// The Users, by identifier.
    pub users: HashMap<Id, UserView>,
    /// The Users in the order the record joined them.
    pub user_order: Vec<Id>,
    /// The Providers, by identifier.
    pub providers: HashMap<Id, ProviderView>,
    /// The Models, by identifier.
    pub models: HashMap<Id, ModelView>,
    /// The Space's default thinking level.
    pub default_thinking: Option<neha::surface::ThinkingLevel>,
    /// Whether a User who joins without a Bot receives one. `None` is the
    /// record before the setting existed, which reads as on.
    pub(crate) welcome_bot_setting: Option<bool>,
    /// Whether an Admin paused all Standing Work.
    pub standing_work_paused: bool,
    /// The Space's Desktop quotas, when an Admin set them. `None` reads the
    /// deployment defaults.
    pub(crate) desktop_quotas: Option<(u32, u32)>,
    /// The Bots, by identifier.
    pub bots: HashMap<Id, BotView>,
    /// The Computers, by identifier.
    pub computers: HashMap<Id, ComputerView>,
    /// The Computers in the order the record created them.
    pub computer_order: Vec<Id>,
    /// The Chats, by identifier.
    pub chats: HashMap<Id, ChatView>,
    /// The Groups, by identifier.
    pub groups: HashMap<Id, GroupView>,
    /// The Groups in the order the record created them.
    pub group_order: Vec<Id>,
    /// The Threads of each Group, by root Message.
    pub group_threads: HashMap<Id, HashMap<Id, ThreadView>>,
    /// The Tasks, by identifier.
    pub tasks: BTreeMap<Id, TaskView>,
    /// The Boards, by identifier.
    pub boards: BTreeMap<Id, BoardView>,
    /// Recorded notification mutes, by User and scope.
    pub notification_mutes: HashMap<(Id, NotificationScope), bool>,
    /// How each User's Messages behave while a Run is in flight, when the
    /// User changed the default. A User with no entry steers.
    pub in_flight_modes: HashMap<Id, neha::record::InFlightMode>,
    /// The Bot each User opens first, when they chose one.
    pub primary_bots: HashMap<Id, Id>,
    /// The Users whose entry point was already written, so the Space offers a
    /// first Bot once and never resurrects one the User removed.
    pub primary_bot_initialized: std::collections::HashSet<Id>,
    /// The runs each Chat follows, so its state is projected from an index
    /// instead of a scan of the record's runs.
    chat_runs: HashMap<Id, chats::ChatRuns>,
    /// The Messages, in cursor order.
    pub messages: Vec<MessageView>,
    /// The Files, in cursor order.
    pub files: Vec<FileView>,
    /// The Pages, by identifier.
    pub pages: HashMap<Id, PageRecord>,
    /// The runs, by identifier.
    pub runs: HashMap<Id, RunView>,
    /// The usage each Run's recorded Model calls have billed.
    run_usage: HashMap<Id, RunUsage>,
    /// The Messages that steered each Run, in record order. A Message a
    /// recorded reply consumed is read from that reply, not removed here, so
    /// a replay rebuilds the same input the Model read.
    pub(crate) run_steers: HashMap<Id, Vec<Id>>,
    /// The approvals in the order the record asked them.
    pub approvals: Vec<ApprovalView>,
    /// The lasting rules in the order the record added them.
    pub rules: Vec<RuleView>,
    /// The skills in both libraries, in the order the record added them.
    pub skills: Vec<SkillView>,
    /// The MCP servers in the order the record connected them.
    pub mcps: Vec<McpServerView>,
    /// The installed packages, in the order the record installed them.
    pub plugins: Vec<PluginView>,
    /// What removed MCP servers were, by id, so finishing a cleanup that names
    /// the server needs no scan of the record. Only a removal fills it, and a
    /// server id is never reused, so a later add never clears an entry.
    removed_mcps: HashMap<Id, RemovedMcpView>,
    /// The memory entries in the order the record added them; a removed entry
    /// is gone and a replaced one keeps its record but no longer applies.
    pub memories: Vec<MemoryView>,
    /// The Vault entries in the order the record saved them; a replaced or
    /// removed entry is gone.
    pub vault: Vec<VaultView>,
    /// The credential requests, by identifier. A decided request stays so its
    /// run's answer can refer to it; a removed entry's request keeps no entry.
    pub vault_requests: HashMap<Id, VaultRequestView>,
    /// The Questions, by identifier. Decided and expired Questions stay so a
    /// client can read what became of their Cards.
    pub questions: HashMap<Id, QuestionView>,
    /// Standing Work, by identifier. A finished one-time item stays until removal.
    pub standing_work: HashMap<Id, StandingWorkView>,
    /// Standing Work firings, by work, in record order.
    pub standing_firings: HashMap<Id, Vec<StandingWorkFireView>>,
    /// Every Standing Work run admission, for the persistent hourly quota.
    pub standing_admissions: Vec<(Id, Timestamp)>,
    /// The answers Vault tool calls gave, by run, step, and call. A replay
    /// returns the answer instead of asking for the credential again.
    pub vault_answers: HashMap<(Id, u32, String), String>,
    /// The (entry, Computer) pairs a `neha.vault.used` event delivered.
    ///
    /// Not part of the wire model: a value a Computer already received can
    /// appear in a later action's output after the entry becomes unreadable,
    /// so the runtime withholds that output instead of scrubbing bytes it can
    /// no longer name.
    vault_uses: HashSet<(Id, Id)>,
    /// The latest `neha.vault.used` delivery of each entry, by entry.
    ///
    /// Derived from the record, so a replay rebuilds it; a removed entry drops
    /// its use with it. It is not part of the wire model: the listing reads it
    /// to say when and by which Bot the entry was last used.
    vault_last_uses: HashMap<Id, (Timestamp, Id)>,
    /// Each Chat's or Group Thread's current compaction boundary. A later
    /// compaction replaces the entry; the events it replaced stay in the
    /// record.
    pub compactions: HashMap<(Id, Option<Id>, Id), CompactionView>,
    /// The answers memory tool calls gave, by run, step, and call. A replay
    /// returns the answer instead of running the call again.
    pub memory_answers: HashMap<(Id, u32, String), String>,
    /// The plans the record holds, by run, step, and call. A plan write is the
    /// tool result a replay returns, so the record's list is kept beside its
    /// answer.
    pub plan_writes: HashMap<(Id, u32, String), Vec<PlanEntry>>,
    /// The (Bot, acting User, Computer) triples whose first Local use a User
    /// allowed. A Bot moved to another machine asks again there.
    pub first_use_allowed: HashSet<(Id, Id, Id)>,
    /// The (Bot, acting User, skill, script name) that already ran a skill's
    /// script; the first run of each asks.
    pub script_runs: HashSet<(Id, Id, Id, String)>,
    /// The (Bot, acting User, server, tool) that already called a server's
    /// tool; the first call of each asks.
    pub mcp_calls: HashSet<(Id, Id, Id, String)>,
    /// The runs in which a User allowed a screen action. A non-lasting allow
    /// covers every later screen action of that run, so the record's decision
    /// is enough and no second card appears.
    pub screen_runs: HashSet<Id>,
    /// The Model's replies per run, in the order the record holds them.
    pub replies: HashMap<Id, Vec<RunReply>>,
    /// Runs a Space start found interrupted and may recover. It is not part of
    /// the record: a later start rebuilds it from the same events.
    pub recovered_runs: HashSet<Id>,
    /// Recovered runs whose final answer is already in the record, so they
    /// need no Computer to finish.
    pub final_recovered_runs: HashSet<Id>,
    /// The sentence each resumed run reads on its first request, when it
    /// stood aside for a User. It is live state: a restart rebuilds it from
    /// the wait it finds in the record.
    pub resume_notes: HashMap<Id, String>,
    /// Runs that resumed from a wait for the User's screen and have not
    /// completed the step in which they observed it.
    ///
    /// A handoff changes what is on the screen, so the run's next Computer
    /// action must be a fresh screenshot. The guard lasts the whole step the
    /// resumed reply makes: the picture clears it only when that step
    /// completes, so a restart between the screenshot and the step keeps
    /// refusing the calls the reply made without it. It is live state rebuilt
    /// from the record's resume and step events.
    pub handoff_runs: HashSet<Id>,
    /// The cursor of the resume that started each run's handoff guard, so a
    /// recovery can tell a reply made before the handoff from one made after.
    handoff_since: HashMap<Id, Seq>,
    /// The runs whose guarded step recorded a successful built-in screenshot
    /// with its picture. The step's own record clears the guard.
    handoff_observed: HashSet<Id>,
    /// The cursor of each recorded reply, by run and step, so a recovery can
    /// place a reply before or after the handoff it must respect.
    reply_seqs: HashMap<(Id, u32), Seq>,
    /// The calls of each run's in-flight step that a wait already recorded as
    /// skipped, by run. A completed step's own record replaces the entry, so
    /// this holds only the skips a resume has to read before its step ends.
    pub wait_skips: HashMap<Id, Vec<neha::record::SkippedCall>>,
    /// How many control transitions each screen has had, by Computer and Bot.
    ///
    /// A transition is a claim, a release, an expiry, or a move: the Space
    /// states the count with every control notice, so the Computer and the
    /// Space compare one generation that only control changes move. The count
    /// comes from the record, so replaying the events derives the same number
    /// at every point in the record. A screenshot records the count it was
    /// taken at, and a screen whose count moved makes the picture stale.
    screen_generations: HashMap<(Id, Id), u64>,
    /// The handoff generation each run last took a screenshot at.
    run_observations: HashMap<Id, u64>,
    /// The handoff generation each run's current Model decision was bound to,
    /// by run.
    ///
    /// The binding is the run's last picture when the Model request began, or
    /// the generation the run's first request began at when it holds no
    /// picture. A picture-less binding stays across requests: a Model request
    /// made after a handoff is not a look at the screen. A screenshot the reply
    /// itself takes does not move it, and only a later Model request binds a
    /// newer observation.
    run_decisions: HashMap<Id, Option<u64>>,
    /// The runs that must take a fresh screenshot before their next screen
    /// input.
    ///
    /// Dispatch sets this when it refuses a screen input whose screen changed
    /// hands after the reply was decided: asking the Model again is not a look
    /// at the screen, so every input waits until a successful built-in
    /// screenshot and a new Model decision bind it. It is rebuilt from the
    /// record's action results.
    observation_required: HashSet<Id>,
    /// The handoff generation each screenshot action started at, by action.
    ///
    /// A screenshot's result can land after a handoff; the picture shows the
    /// screen as it was when the action started, so the run's observation
    /// records that generation rather than the one in force at the result.
    screenshot_generations: HashMap<Id, u64>,
    /// The Computer each Bot moved from most recently.
    ///
    /// The end of a moved screen's control belongs to the screen the Bot left,
    /// and the record writes the move before that end.
    screen_moved_from: HashMap<Id, Id>,
    /// The address this Space answers at, once it is bound.
    pub url: Option<String>,
    /// Short-lived credentials a Bot's shell uses to reach this Space. They
    /// live in memory only: a restart drops them and a later run issues new
    /// ones.
    pub bot_tokens: HashMap<String, BotToken>,
    /// Hosted Computers whose Workspace is being reset. The pumps skip them
    /// until the clear finishes, so no run starts on a half-emptied folder.
    pub resetting_computers: HashSet<Id>,
}

impl State {
    /// Returns whether a User muted notifications for an object.
    #[must_use]
    pub fn muted(&self, user: Id, scope: NotificationScope) -> bool {
        self.notification_muted(user, scope, None)
    }

    /// Returns whether any Space, object, or Bot scope mutes a notification.
    #[must_use]
    pub fn notification_muted(&self, user: Id, scope: NotificationScope, bot: Option<Id>) -> bool {
        self.notification_mutes
            .get(&(user, NotificationScope::Space))
            .copied()
            .unwrap_or(false)
            || self
                .notification_mutes
                .get(&(user, scope))
                .copied()
                .unwrap_or(false)
            || bot
                .and_then(|bot| {
                    self.notification_mutes
                        .get(&(user, NotificationScope::Bot { bot }))
                })
                .copied()
                .unwrap_or(false)
    }

    /// Returns a Chat the User owns.
    #[must_use]
    pub fn owned_chat(&self, chat: Id, owner: Id) -> Option<&ChatView> {
        self.chats.get(&chat).filter(|chat| chat.owner == owner)
    }

    /// Returns a Chat the User reads: its owner, while its Bot still lets them
    /// use it.
    ///
    /// Removing a Bot's sharing hides the Chats with it, though the record
    /// keeps them and restoring the sharing returns the same Chat.
    #[must_use]
    pub fn reads_chat(&self, chat: Id, account: Id) -> Option<&ChatView> {
        self.chats
            .get(&chat)
            .filter(|chat| chat.owner == account && self.can_use_bot(chat.bot, account).is_some())
    }

    /// Returns whether an Account may read a Chat or Group.
    #[must_use]
    pub fn reads_conversation(&self, conversation: Id, account: Id) -> bool {
        self.reads_chat(conversation, account).is_some()
            || self.reads_group(conversation, account).is_some()
    }

    /// Returns whether a Run has handed work to another Bot and may end silently.
    #[must_use]
    pub fn run_may_finish_silently(&self, run: Id) -> bool {
        self.messages
            .iter()
            .any(|message| message.run == Some(run) && message.handoff.is_some())
    }

    /// Returns whether a User may start work for a Bot in a Conversation.
    #[must_use]
    pub fn can_act_in_conversation(&self, conversation: Id, bot: Id, account: Id) -> bool {
        if let Some(chat) = self.chats.get(&conversation) {
            return chat.owner == account
                && chat.bot == bot
                && self.can_use_bot(bot, account).is_some();
        }
        self.group_role(conversation, account)
            .is_some_and(|role| role.includes(GroupRole::Post))
            && self.bot_role(conversation, bot).is_some()
    }

    /// Returns a Page by identifier.
    #[must_use]
    pub fn page(&self, page: Id) -> Option<&PageView> {
        self.pages.get(&page).map(|record| &record.view)
    }

    /// Returns a Page the account may read.
    ///
    /// Page access is independent of the Chat it came from and of the Bot
    /// that authored it: the owner, the People the owner named, or every
    /// member of a Space-shared Page may read it.
    #[must_use]
    pub fn reads_page(&self, page: Id, account: Id) -> Option<&PageView> {
        self.page(page)
            .filter(|page| self.page_readable(page, account))
    }

    /// Whether one Page's access lets the account read it.
    fn page_readable(&self, page: &PageView, account: Id) -> bool {
        page.access.allows(page.owner, account)
            || (page.access == PageAccess::Group && self.user_in_group(page.chat, account))
    }

    /// Returns the Pages one Bot hosts that the account may read.
    #[must_use]
    pub fn pages_for(&self, bot: Id, account: Id) -> Vec<PageSummaryView> {
        let mut pages: Vec<PageSummaryView> = self
            .pages
            .values()
            .map(|record| &record.view)
            .filter(|page| page.bot == bot && self.page_readable(page, account))
            .map(|page| PageSummaryView {
                id: page.id,
                chat: page.chat,
                title: page.title.clone(),
                current_version: page.current_version,
                owner: page.owner,
                bot: page.bot,
                access: page.access.clone(),
                shared: page.owner != account,
                updated: page.updated,
            })
            .collect();
        pages.sort_by(|left, right| {
            right
                .updated
                .cmp(&left.updated)
                .then_with(|| left.id.cmp(&right.id))
        });
        pages
    }

    /// Returns a Bot the User owns.
    #[must_use]
    pub fn owned_bot(&self, bot: Id, owner: Id) -> Option<&BotView> {
        self.bots.get(&bot).filter(|bot| bot.owner == owner)
    }

    /// Returns whether a Bot may manage the owner's Space for this acting User.
    ///
    /// This is the single authority for offering, approving, and executing the
    /// Space management tools. Sharing a Bot never shares this capability.
    #[must_use]
    pub fn manages_space(&self, bot: Id, acting: Id) -> bool {
        self.bots
            .get(&bot)
            .is_some_and(|view| view.manage_bots && view.owner == acting)
    }

    /// Returns whether a User may answer a management Approval.
    ///
    /// In a Group the acting User or the Bot's owner may answer. Other Group
    /// writers cannot authorize the owner's Bots and Groups.
    #[must_use]
    pub fn may_answer_space_management(&self, bot: Id, acting: Id, user: Id) -> bool {
        user == acting || self.bots.get(&bot).is_some_and(|view| view.owner == user)
    }

    /// Returns a Bot the User may use, whether it owns it or was allowed it.
    #[must_use]
    pub fn can_use_bot(&self, bot: Id, account: Id) -> Option<&BotView> {
        self.bots
            .get(&bot)
            .filter(|bot| bot.access.allows(bot.owner, account))
    }

    /// Records one billed Model reply. Retries are distinct calls even when
    /// they share a step number.
    pub(crate) fn record_run_reply_usage(
        &mut self,
        run: Id,
        step: u32,
        usage: Option<Usage>,
    ) -> bool {
        let Some(usage) = usage else {
            return false;
        };
        let recorded = self.run_usage.entry(run).or_default();
        recorded.total += usage;
        recorded.replies.insert(step);
        true
    }

    /// Records a legacy RunStep that has no billed reply of its own.
    pub(crate) fn record_run_step_usage(
        &mut self,
        run: Id,
        step: u32,
        usage: Option<Usage>,
    ) -> bool {
        let Some(usage) = usage else {
            return false;
        };
        let recorded = self.run_usage.entry(run).or_default();
        if recorded.replies.contains(&step) || !recorded.steps.insert(step) {
            return false;
        }
        recorded.total += usage;
        true
    }

    /// Adds usage a terminal event reports for calls with no reply or step event,
    /// such as a Provider stream that failed before its reply was recorded.
    pub(crate) fn record_run_finished_usage(&mut self, run: Id, usage: Option<Usage>) -> bool {
        let total = self.finished_usage(run, usage);
        let changed = total != self.run_usage(run);
        self.run_usage.entry(run).or_default().total = total;
        changed
    }

    /// Returns the authoritative total a terminal event should report.
    pub(crate) fn finished_usage(&self, run: Id, terminal: Option<Usage>) -> Usage {
        let Some(terminal) = terminal else {
            return self.run_usage(run);
        };
        self.run_usage(run) + unrecorded_usage(terminal, self.run_usage(run))
    }

    /// Returns the deduplicated usage of one Run's recorded Model calls.
    #[must_use]
    pub fn run_usage(&self, run: Id) -> Usage {
        self.run_usage
            .get(&run)
            .map_or_else(Usage::default, |usage| usage.total)
    }

    /// Refreshes the Run view's usage from the same deduplicated ledger.
    pub(crate) fn refresh_run_usage(&mut self, run: Id, seq: Seq) {
        let usage = self.run_usage(run);
        if let Some(view) = self.runs.get_mut(&run) {
            view.usage = Some(usage);
            view.usage_seq = seq;
        }
    }

    /// Aggregates every Bot's usage in one pass over retained Runs.
    ///
    /// A Run belongs to a window by its start time, and its O(1) usage total
    /// contributes to that window. `since` is the earliest retained Run start.
    #[must_use]
    pub fn bot_usages(&self, now: Timestamp) -> HashMap<Id, BotUsage> {
        const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
        let seven_days = now.as_microseconds().saturating_sub(7 * DAY_MICROS);
        let thirty_days = now.as_microseconds().saturating_sub(30 * DAY_MICROS);
        let mut usages: HashMap<Id, BotUsage> = HashMap::new();
        for run in self.runs.values() {
            let Some(started) = run.started_at else {
                continue;
            };
            let usage = usages.entry(run.bot).or_default();
            usage.since = Some(usage.since.map_or(started, |since| since.min(started)));
            let run_usage = self.run_usage(run.id);
            usage.total += run_usage;
            let started = started.as_microseconds();
            if started <= now.as_microseconds() && started >= thirty_days {
                usage.last_30_days += run_usage;
                if started >= seven_days {
                    usage.last_7_days += run_usage;
                }
            }
        }

        usages
    }

    /// Aggregates one Bot's usage from the Runs the projection still retains.
    #[must_use]
    pub fn bot_usage(&self, bot: Id, now: Timestamp) -> BotUsage {
        self.bot_usages(now).remove(&bot).unwrap_or_default()
    }

    /// Returns the User's own Chat with a Bot, when it exists.
    #[must_use]
    pub fn chat_with(&self, bot: Id, account: Id) -> Option<&ChatView> {
        self.chats
            .values()
            .find(|chat| chat.bot == bot && chat.owner == account)
    }

    /// Returns whether a Bot's first Local use for a User on one Computer was
    /// allowed.
    #[must_use]
    pub fn first_use_allowed(&self, bot: Id, acting: Id, computer: Id) -> bool {
        self.first_use_allowed.contains(&(bot, acting, computer))
    }

    /// Returns whether a run's User already allowed a screen action in it.
    #[must_use]
    pub fn screen_run_allowed(&self, run: Id) -> bool {
        self.screen_runs.contains(&run)
    }

    /// Returns an approval by identifier.
    #[must_use]
    pub fn approval(&self, approval: Id) -> Option<&ApprovalView> {
        self.approvals.iter().find(|view| view.approval == approval)
    }

    /// Returns whether a run's source Message was written by a User.
    ///
    /// Attendance is not stored state: a Bot-authored handoff is unattended,
    /// and every other source is unattended too. This projection derivation is
    /// the one authority for request expiry.
    #[must_use]
    pub fn attended(&self, run: &RunView) -> bool {
        if run.origin == neha::record::RunOrigin::StandingWork {
            return false;
        }
        self.messages
            .iter()
            .find(|message| message.id == run.message)
            .is_some_and(|message| matches!(message.author, Author::User(_)))
    }

    /// Returns a Question by identifier.
    #[must_use]
    pub fn question(&self, question: Id) -> Option<&QuestionView> {
        self.questions.get(&question)
    }

    /// Returns the undecided Question one run waits on.
    #[must_use]
    pub fn pending_question_for(&self, run: Id) -> Option<&QuestionView> {
        self.runs
            .get(&run)
            .and_then(|run| run.question)
            .and_then(|question| {
                self.questions
                    .get(&question)
                    .filter(|question| question.pending())
            })
    }

    /// Returns the Question one run can resume from, answered or expired.
    #[must_use]
    pub fn resumable_question(&self, run: Id) -> Option<&QuestionView> {
        self.questions
            .values()
            .filter(|question| {
                question.run == run
                    && !question.pending()
                    && !self
                        .runs
                        .get(&run)
                        .is_some_and(|run| run.steps.iter().any(|step| step.index == question.step))
            })
            .max_by_key(|question| question.seq)
    }

    /// Returns the exact answer recorded for one Question call.
    #[must_use]
    pub fn question_answer(&self, run: Id, step: u32, call: &str) -> Option<String> {
        self.questions
            .values()
            .find(|question| question.run == run && question.step == step && question.call == call)
            .and_then(|question| match &question.decision {
                Some(QuestionDecision::Answered { text, .. }) => Some(
                    question
                        .answer
                        .and_then(|answer| {
                            self.messages.iter().find(|message| message.id == answer)
                        })
                        .map(|message| self.model_text(message))
                        .unwrap_or_else(|| text.clone()),
                ),
                Some(QuestionDecision::Skipped) => Some("skipped".to_owned()),
                None if question.expired => Some("expired".to_owned()),
                None => None,
            })
    }

    /// Returns every Question of one Conversation in record order, whatever its state.
    ///
    /// A Question is a Bot Message with a Card; the Message keeps the question
    /// and this view keeps what became of it, so a client that opens the
    /// Conversation later renders the Card's outcome.
    #[must_use]
    pub fn questions_in(&self, conversation: Id) -> Vec<&QuestionView> {
        let mut views: Vec<&QuestionView> = self
            .questions
            .values()
            .filter(|question| question.chat == conversation)
            .collect();
        views.sort_by_key(|question| question.seq);
        views
    }

    /// Returns the approvals that still wait for their acting User.
    ///
    /// A stopped run ends the request that waited: its approval keeps its place
    /// in the record but no longer waits, so no client can answer it.
    #[must_use]
    pub fn approvals_for(&self, acting: Id, chat: Option<Id>) -> Vec<&ApprovalView> {
        self.approvals
            .iter()
            .filter(|view| view.acting == acting && view.decided.is_none())
            .filter(|view| chat.is_none_or(|chat| view.chat == chat))
            .filter(|view| {
                self.runs.get(&view.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                })
            })
            .collect()
    }

    /// Returns the Approval projections visible in a Conversation.
    #[must_use]
    pub fn approvals_visible_in(&self, conversation: Id, account: Id) -> Vec<ApprovalAudienceView> {
        if !self.reads_conversation(conversation, account) {
            return Vec::new();
        }
        self.approvals
            .iter()
            .filter(|view| view.chat == conversation)
            .filter(|view| {
                self.runs.get(&view.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                })
            })
            .map(|view| ApprovalAudienceView {
                approval: view.approval,
                conversation,
                thread: self
                    .runs
                    .get(&view.run)
                    .and_then(|run| {
                        self.messages
                            .iter()
                            .find(|message| message.id == run.message)
                    })
                    .map(|message| message.thread_id.unwrap_or(message.id)),
                bot: view.bot,
                computer: view.computer,
                action: view.action,
                tool: view.tool.clone(),
                arguments: Some(view.arguments.clone()),
                summary: view.summary.clone(),
                reason: view.reason,
                cautions: view.cautions.clone(),
                lasting_scope: view.lasting_scope.clone(),
                cwd: view.cwd.clone(),
                waiting_on: view.acting,
                decided: view.decided,
                expires_at: view.expires_at,
                expired: view.expired,
                can_answer: (if view.reason == ApprovalReason::SpaceManagement {
                    self.may_answer_space_management(view.bot, view.acting, account)
                } else if self.groups.contains_key(&conversation) {
                    self.group_role(conversation, account)
                        .is_some_and(|role| role.includes(GroupRole::Post))
                } else {
                    view.acting == account
                }) && view.decided.is_none()
                    && !view.expired
                    && self.runs.get(&view.run).is_some_and(|run| {
                        run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                    }),
            })
            .collect()
    }

    /// Returns the rules of one Bot.
    #[must_use]
    pub fn rules_of(&self, bot: Id) -> Vec<&RuleView> {
        self.rules.iter().filter(|rule| rule.bot == bot).collect()
    }

    /// Returns a skill by identifier.
    #[must_use]
    pub fn skill(&self, skill: Id) -> Option<&SkillView> {
        self.skills.iter().find(|view| view.id == skill)
    }

    /// Returns the skills a Bot may use: the Space's, when enabled for it,
    /// and those in its own library when enabled for it.
    #[must_use]
    pub fn skills_of(&self, bot: Id) -> Vec<&SkillView> {
        let Some(view) = self.bots.get(&bot) else {
            return Vec::new();
        };
        view.skills
            .iter()
            .filter_map(|skill| self.skill(*skill))
            .filter(|skill| {
                skill.library == SkillLibrary::Space
                    || matches!(skill.bot, Some(owner) if owner == bot)
            })
            .filter(|skill| self.plugin_offers(skill.plugin))
            .collect()
    }

    /// Returns whether the Space offers a package, or everything not from one.
    #[must_use]
    pub fn plugin_offers(&self, plugin: Option<Id>) -> bool {
        plugin.is_none_or(|plugin| {
            self.plugins
                .iter()
                .any(|view| view.plugin == plugin && view.enabled)
        })
    }

    /// Returns the enabled skill a Bot has under a name.
    #[must_use]
    pub fn skill_named(&self, bot: Id, name: &str) -> Option<&SkillView> {
        self.skills_of(bot)
            .into_iter()
            .find(|skill| skill.name == name)
    }

    /// Whether a skill a User adds to a library is theirs to add.
    #[must_use]
    pub fn skill_library_allowed(&self, library: SkillLibrary, bot: Option<Id>, user: Id) -> bool {
        match library {
            SkillLibrary::Space => bot.is_none(),
            SkillLibrary::Bot => bot.is_some_and(|bot| self.owned_bot(bot, user).is_some()),
        }
    }

    /// Whether the Bot and the acting User already ran one skill's script.
    #[must_use]
    pub fn script_run_allowed(&self, bot: Id, acting: Id, skill: Id, script: &str) -> bool {
        self.script_runs
            .contains(&(bot, acting, skill, script.to_owned()))
    }

    /// Returns one MCP server.
    #[must_use]
    pub fn mcp(&self, server: Id) -> Option<&McpServerView> {
        self.mcps.iter().find(|view| view.server == server)
    }

    /// Returns the server with one name.
    #[must_use]
    pub fn mcp_named(&self, name: &str) -> Option<&McpServerView> {
        self.mcps.iter().find(|view| view.name == name)
    }

    /// Returns what a removed MCP server was, when the record removed it.
    ///
    /// The entry exists only to finish a cleanup that names the server; it is
    /// never how a server that is still connected is read.
    #[must_use]
    pub fn removed_mcp(&self, server: Id) -> Option<&RemovedMcpView> {
        self.removed_mcps.get(&server)
    }

    /// Returns the MCP servers a Bot may call for this acting User.
    ///
    /// A server the Space connected is every Bot's; a server a User connected
    /// is offered only while the Bot acts for that User.
    #[must_use]
    pub fn mcps_of(&self, bot: Id, acting: Id) -> Vec<&McpServerView> {
        let Some(view) = self.bots.get(&bot) else {
            return Vec::new();
        };
        view.mcps
            .iter()
            .filter_map(|server| self.mcp(*server))
            .filter(|server| match server.scope {
                McpScope::Space => true,
                McpScope::User => server.user == Some(acting),
            })
            .filter(|server| self.plugin_offers(server.plugin))
            .collect()
    }

    /// Whether the Bot and the acting User already called one server's tool.
    #[must_use]
    pub fn mcp_call_allowed(&self, bot: Id, acting: Id, server: Id, tool: &str) -> bool {
        self.mcp_calls
            .contains(&(bot, acting, server, tool.to_owned()))
    }

    /// Returns every memory entry of one Bot, a replaced entry included.
    #[must_use]
    pub fn memories_of(&self, bot: Id) -> Vec<&MemoryView> {
        self.memories
            .iter()
            .filter(|entry| entry.bot == bot)
            .collect()
    }

    /// Returns the memory entries of one Bot that still apply.
    #[must_use]
    pub fn active_memories_of(&self, bot: Id) -> Vec<&MemoryView> {
        self.memories
            .iter()
            .filter(|entry| entry.bot == bot && !entry.superseded)
            .collect()
    }

    /// Returns the bytes of one kind one Bot's memory holds.
    #[must_use]
    pub fn memory_used(&self, bot: Id, kind: MemoryKind) -> usize {
        self.memories
            .iter()
            .filter(|entry| entry.bot == bot && !entry.superseded && entry.kind == kind)
            .map(|entry| entry.text.len())
            .sum()
    }

    /// Returns the answer one memory tool call recorded, when it has one.
    ///
    /// The answer is keyed by the run, the step, and the call's identifier, so
    /// a replay finds the exact text the Model read and does not run the call
    /// again.
    #[must_use]
    pub fn memory_answer(&self, run: Id, step: u32, call: &str) -> Option<&str> {
        self.memory_answers
            .get(&(run, step, call.to_owned()))
            .map(String::as_str)
    }

    /// Returns the Vault entries one User holds, in record order.
    #[must_use]
    pub fn vault_entries_of(&self, owner: Id) -> Vec<&VaultView> {
        self.vault
            .iter()
            .filter(|entry| entry.owner == owner)
            .collect()
    }

    /// Returns one User's Vault entry under a name.
    #[must_use]
    pub fn vault_entry_named(&self, owner: Id, name: &str) -> Option<&VaultView> {
        self.vault
            .iter()
            .find(|entry| entry.owner == owner && entry.name == name)
    }

    /// Returns a Vault entry by identifier.
    #[must_use]
    pub fn vault_entry(&self, entry: Id) -> Option<&VaultView> {
        self.vault.iter().find(|view| view.entry == entry)
    }

    /// Returns the credential requests the acting User still has to answer,
    /// oldest first.
    ///
    /// A request ends when its run does: a stopped run's request stays in the
    /// record but no longer waits, so no client can answer it.
    #[must_use]
    pub fn vault_requests_for(&self, acting: Id) -> Vec<&VaultRequestView> {
        let mut requests: Vec<&VaultRequestView> = self
            .vault_requests
            .values()
            .filter(|view| {
                view.acting == acting
                    && view.pending()
                    && self
                        .runs
                        .get(&view.run)
                        .is_some_and(|run| run.status == RunStatus::Waiting)
            })
            .collect();
        requests.sort_by_key(|view| view.seq);

        requests
    }

    /// Returns every credential request one Chat holds for one User, oldest
    /// first.
    ///
    /// It includes the answered ones: a Chat keeps the Cards it showed, so a
    /// client reads what became of each request after the answer.
    #[must_use]
    pub fn vault_requests_in(&self, acting: Id, chat: Id) -> Vec<&VaultRequestView> {
        let mut requests: Vec<&VaultRequestView> = self
            .vault_requests
            .values()
            .filter(|view| view.acting == acting && view.chat == chat)
            // A request whose run ended shows only when it was answered: an
            // unanswered one ends with its run and takes no answer.
            .filter(|view| {
                !view.pending()
                    || self
                        .runs
                        .get(&view.run)
                        .is_some_and(|run| run.status == RunStatus::Waiting)
            })
            .collect();
        requests.sort_by_key(|view| view.seq);

        requests
    }

    /// Returns the credential request one run waits to resume from.
    ///
    /// The request is saved and its tool call not yet answered: the run is
    /// running again, and a restart or the pump continues it from the record.
    #[must_use]
    pub fn vault_request_for(&self, run: Id) -> Option<&VaultRequestView> {
        self.vault_requests
            .values()
            .filter(|view| view.run == run && view.saved && !view.answered && !view.declined)
            .min_by_key(|view| view.seq)
    }

    /// Returns the saved, unanswered credential request one run waits on.
    ///
    /// The same request [`State::vault_request_for`] names; the resume path
    /// reads it by this name because it continues the run, not a card.
    #[must_use]
    pub fn saved_vault_request(&self, run: Id) -> Option<&VaultRequestView> {
        self.vault_request_for(run)
    }

    /// Returns the saved or expired credential request one run resumes from.
    #[must_use]
    pub fn resumable_vault_request(&self, run: Id) -> Option<&VaultRequestView> {
        self.vault_requests
            .values()
            .filter(|view| {
                view.run == run && !view.declined && !view.answered && (view.saved || view.expired)
            })
            .min_by_key(|view| view.seq)
    }

    /// Returns the answer one Vault tool call recorded, when it has one.
    ///
    /// The answer is keyed by the run, the step, and the call's identifier, so
    /// a replay finds the exact text the Model read and does not ask for the
    /// credential again.
    #[must_use]
    pub fn vault_answer(&self, run: Id, step: u32, call: &str) -> Option<&str> {
        self.vault_answers
            .get(&(run, step, call.to_owned()))
            .map(String::as_str)
    }

    /// Returns the Vault entries one Bot may use for one User.
    ///
    /// The entry is the User's own and its `bots` admits this Bot; the record
    /// order is the order the record saved them.
    #[must_use]
    pub fn usable_vault_entries(&self, owner: Id, bot: Id) -> Vec<&VaultView> {
        self.vault
            .iter()
            .filter(|entry| entry.owner == owner && entry.bots.allows(bot))
            .collect()
    }

    /// Returns whether one Vault entry was delivered to one Computer before.
    ///
    /// The durable `neha.vault.used` events name every entry a Computer's
    /// action carried. A value the Computer received then can appear in a later
    /// action's output even after its entry becomes unreadable, so the runtime
    /// asks this before deciding whether an output can be scrubbed.
    #[must_use]
    pub(crate) fn vault_use_seen(&self, entry: Id, computer: Id) -> bool {
        self.vault_uses.contains(&(entry, computer))
    }

    /// Returns the latest recorded use of one Vault entry.
    ///
    /// The projection keeps the `neha.vault.used` event's timestamp and the Bot
    /// whose action delivered the entry; the listing shows them. A replaced
    /// value keeps the use, because the entry was used whichever value it held.
    #[must_use]
    pub(crate) fn vault_last_use(&self, entry: Id) -> Option<(Timestamp, Id)> {
        self.vault_last_uses.get(&entry).copied()
    }

    /// Returns every Vault entry one Computer was delivered before, each once.
    ///
    /// A shared Computer keeps a value in its workspace after the Bot that
    /// received it stops acting: another Bot that may not select the entry can
    /// still read its bytes. The runtime asks for the whole Computer's uses
    /// when it decides whether an output can be scrubbed.
    #[must_use]
    pub(crate) fn vault_uses_on(&self, computer: Id) -> Vec<Id> {
        let mut entries: Vec<Id> = self
            .vault_uses
            .iter()
            .filter(|(_, used_on)| *used_on == computer)
            .map(|(entry, _)| *entry)
            .collect();
        entries.sort_unstable();

        entries
    }

    /// Returns how many Vault entries one User holds.
    #[must_use]
    pub fn vault_count(&self, owner: Id) -> usize {
        self.vault
            .iter()
            .filter(|entry| entry.owner == owner)
            .count()
    }

    /// Returns the plan one plan call recorded, when the record kept it.
    ///
    /// The list is keyed by the run, the step, and the call's identifier, so a
    /// replay returns the tool result the Model read instead of running the
    /// call again.
    #[must_use]
    pub fn plan_write(&self, run: Id, step: u32, call: &str) -> Option<&[PlanEntry]> {
        self.plan_writes
            .get(&(run, step, call.to_owned()))
            .map(Vec::as_slice)
    }

    /// Returns whether a User reads a memory entry's text.
    ///
    /// The owner reads the entries of the owner's Chats; another User reads
    /// the entries that are theirs, including the notes the Bot wrote while
    /// acting for them. Everyone who may remove an entry reads it.
    #[must_use]
    pub fn reads_memory(&self, entry: &MemoryView, viewer: Id) -> bool {
        let Some(bot) = self.bots.get(&entry.bot) else {
            return false;
        };
        if entry.author == viewer || (entry.author_bot && entry.acting == viewer) {
            return true;
        }
        match entry.scope {
            MemoryScope::Owner => viewer == bot.owner,
            MemoryScope::User => entry
                .scope_id
                .and_then(|scope| self.chats.get(&scope))
                .is_some_and(|chat| chat.owner == viewer),
            MemoryScope::Group => entry
                .scope_id
                .is_some_and(|group| self.user_in_group(group, viewer)),
        }
    }

    /// Returns the replies the record holds for one run.
    #[must_use]
    pub fn run_replies(&self, run: Id) -> &[RunReply] {
        self.replies.get(&run).map_or(&[], Vec::as_slice)
    }

    /// Returns how one User's Messages behave while a Run is in flight.
    #[must_use]
    pub fn in_flight_mode(&self, user: Id) -> neha::record::InFlightMode {
        self.in_flight_modes.get(&user).copied().unwrap_or_default()
    }

    /// Returns the Bot one User opens first, when they chose one.
    #[must_use]
    pub fn primary_bot(&self, user: Id) -> Option<Id> {
        self.primary_bots.get(&user).copied()
    }

    /// Returns whether the User's entry point was ever written.
    #[must_use]
    pub fn primary_bot_initialized(&self, user: Id) -> bool {
        self.primary_bot_initialized.contains(&user)
    }

    /// Returns the Messages that steered a Run and that no recorded reply has
    /// consumed yet, in the record's order.
    ///
    /// The finish guard and the next Model request both read this one list, so
    /// a steer that raced a final answer is never lost and a restart rebuilds
    /// the same input.
    #[must_use]
    pub fn unconsumed_steers(&self, run: Id) -> Vec<Id> {
        let Some(steered) = self.run_steers.get(&run) else {
            return Vec::new();
        };
        let consumed: std::collections::HashSet<Id> = self
            .run_replies(run)
            .iter()
            .flat_map(|reply| reply.consumed_steers.iter().copied())
            .collect();
        steered
            .iter()
            .copied()
            .filter(|message| !consumed.contains(message))
            .collect()
    }

    /// Returns whether the Run may end now.
    ///
    /// Live completion and recovery both read this guard under the Bot's
    /// gate: a Run with a steer the Model has not read continues instead of
    /// writing its end.
    #[must_use]
    pub fn can_finish_run(&self, run: Id) -> bool {
        self.unconsumed_steers(run).is_empty()
    }

    /// Returns the latest approval of one run.
    #[must_use]
    pub fn latest_approval(&self, run: Id) -> Option<&ApprovalView> {
        self.approvals
            .iter()
            .filter(|view| view.run == run)
            .max_by_key(|view| view.seq)
    }

    /// Marks a run the current Space start recovered from an interruption.
    pub fn mark_recovered(&mut self, run: Id) {
        self.recovered_runs.insert(run);
    }

    /// Marks a recovered run that ends from its recorded final answer.
    pub fn mark_final_recovered(&mut self, run: Id) {
        self.recovered_runs.insert(run);
        self.final_recovered_runs.insert(run);
    }

    /// Returns whether a recovered run needs no Computer to finish.
    #[must_use]
    pub fn is_final_recovered(&self, run: Id) -> bool {
        self.final_recovered_runs.contains(&run)
    }

    /// Returns whether a Hosted Computer's Workspace is being reset.
    #[must_use]
    pub fn is_resetting(&self, computer: Id) -> bool {
        self.resetting_computers.contains(&computer)
    }

    /// Marks a Hosted Computer's Workspace as being reset.
    pub fn begin_reset(&mut self, computer: Id) {
        self.resetting_computers.insert(computer);
    }

    /// Clears the reset mark once the Workspace is ready again.
    pub fn end_reset(&mut self, computer: Id) {
        self.resetting_computers.remove(&computer);
    }

    /// Returns whether this Space start recovered the run.
    #[must_use]
    pub fn is_recovering(&self, run: &RunView) -> bool {
        run.status == RunStatus::Running && self.recovered_runs.contains(&run.id)
    }

    /// Returns whether a run may resume: its approval was allowed or expired,
    /// the approved action has not started, and the step it waits in has not
    /// completed; its credential request was saved or expired and the record
    /// does not hold the answer yet; or its Question was answered or expired.
    ///
    /// An answer the run stood aside under no longer selects the approval
    /// path: the wait recorded its call as skipped, and the step's own record
    /// keeps that skip once `RunStep` removed the wait's interim list. The run
    /// then continues through the handoff recovery like any other resume of
    /// that wait, and a later start never dispatches the approved action.
    #[must_use]
    pub fn is_resumable(&self, run: &RunView) -> bool {
        run.status == RunStatus::Running
            && (self.resumable_vault_request(run.id).is_some()
                || self.resumable_question(run.id).is_some()
                || self.latest_approval(run.id).is_some_and(|approval| {
                    (approval.decided == Some(true) || approval.expired)
                        && !run
                            .actions
                            .iter()
                            .any(|action| action.id == approval.action)
                        && !run.steps.iter().any(|step| step.index == approval.step)
                        && (approval.expired
                            || !self.wait_skips.get(&run.id).is_some_and(|skipped| {
                                skipped
                                    .iter()
                                    .any(|skip| skip.answers(approval.index, &approval.call))
                            }))
                }))
    }

    /// Returns the runs of one Bot that wait for the screen of one Computer,
    /// oldest first.
    ///
    /// A release wakes only the runs whose wait is for control: an unanswered
    /// takeover request is not woken, and a run that started on another
    /// Computer is not on this screen. A control wait an accepted takeover
    /// became is one of them.
    #[must_use]
    pub fn runs_waiting_for_control(&self, computer: Id, bot: Id) -> Vec<RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.computer == Some(computer)
                    && run
                        .waiting
                        .as_ref()
                        .is_some_and(|wait| wait.reason == RunWaitReason::Control)
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs.into_iter().cloned().collect()
    }

    /// Returns the runs of one Bot whose takeover request the User accepted on
    /// one Computer and whose claim has not taken the screen, oldest first.
    #[must_use]
    pub fn accepted_takeovers(&self, computer: Id, bot: Id, user: Id) -> Vec<RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.acting == user
                    && run.computer == Some(computer)
                    && run.waiting.as_ref().is_some_and(|wait| {
                        wait.reason == RunWaitReason::Takeover
                            && wait.answer == Some(TakeoverAnswer::TakeControl)
                    })
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs.into_iter().cloned().collect()
    }

    /// Returns the run of one Bot whose accepted takeover request the User is
    /// withdrawing from one Computer, when there is one.
    #[must_use]
    pub fn accepted_takeover_of(&self, computer: Id, bot: Id, user: Id) -> Option<RunView> {
        self.accepted_takeovers(computer, bot, user)
            .into_iter()
            .next()
    }

    /// Returns whether a run resumed after a User held its screen and has not
    /// completed the step that observed it since.
    #[must_use]
    pub fn is_handoff_resume(&self, run: Id) -> bool {
        self.handoff_runs.contains(&run)
    }

    /// Returns whether the run recorded the observation a handoff resume
    /// needs: a successful built-in screenshot whose picture was recorded
    /// after the latest handoff resume.
    ///
    /// A resume clears the flag, so a picture taken before it never counts as
    /// the fresh look the User's work on the screen requires.
    #[must_use]
    pub fn observed_after_handoff(&self, run: Id) -> bool {
        self.handoff_observed.contains(&run)
    }

    /// Returns how many control transitions one screen has had.
    #[must_use]
    pub fn screen_generation(&self, computer: Id, bot: Id) -> u64 {
        self.screen_generations
            .get(&(computer, bot))
            .copied()
            .unwrap_or(0)
    }

    /// Returns whether one run must take a fresh screenshot before its next
    /// screen input.
    #[must_use]
    pub fn observation_required(&self, run: Id) -> bool {
        self.observation_required.contains(&run)
    }

    /// Records that one run must take a fresh screenshot before its next screen
    /// input.
    ///
    /// Dispatch calls this when it refuses a screen input whose screen changed
    /// hands. Repeating it for a later refusal changes nothing.
    pub fn require_observation(&mut self, run: Id) {
        self.observation_required.insert(run);
    }

    /// Binds the reply the Model request now begins to the observation the run
    /// holds, for the dispatch of that reply's calls.
    ///
    /// The run's last picture is the look the Model decides from. A run that
    /// never took one binds the generation its first request began at, and
    /// keeps that baseline across requests: asking the Model again does not
    /// look at a screen that changed hands. A successful built-in screenshot
    /// recorded at the screen's current generation ends a requirement to look
    /// again, and a picture from before a handoff is no fresh look.
    pub fn begin_decision(&mut self, run: Id, computer: Id, bot: Id) {
        let current = self.screen_generation(computer, bot);
        let observation = match self.run_observations.get(&run).copied() {
            Some(observed) => {
                if observed == current {
                    self.observation_required.remove(&run);
                }
                Some(observed)
            }
            // A screenshot the reply itself takes reaches the run's observation
            // only after the binding, so a picture-less run keeps the baseline
            // it started from until a picture exists.
            None => Some(
                self.run_decisions
                    .get(&run)
                    .copied()
                    .flatten()
                    .unwrap_or(current),
            ),
        };
        self.run_decisions.insert(run, observation);
    }

    /// Returns the observation one run's current Model decision was bound to.
    ///
    /// `None` is a decision the run had no picture for, and a run with no
    /// binding yet has none either.
    #[must_use]
    pub fn run_decision(&self, run: Id) -> Option<u64> {
        self.run_decisions.get(&run).copied().flatten()
    }

    /// Returns whether one run's last picture of its screen is older than the
    /// screen's current control generation.
    ///
    /// The comparison uses the observation the run's current Model decision was
    /// bound to, not the picture the reply itself may have taken. A control
    /// change after the binding moved the screen under the decision, so an
    /// input action the reply asks for must wait for a fresh look. A decision
    /// bound to no picture carries the generation its first request began at,
    /// so a handoff that happened while the Model prepared the reply is stale
    /// like any other.
    #[must_use]
    pub fn screen_observation_is_stale(&self, run: Id, computer: Id, bot: Id) -> bool {
        // A record written before decisions were bound falls back to the run's
        // last picture, which is the same value while no screenshot of the
        // reply has finished.
        let observed = self
            .run_decisions
            .get(&run)
            .copied()
            .flatten()
            .or_else(|| self.run_observations.get(&run).copied());
        observed.is_some_and(|observed| observed != self.screen_generation(computer, bot))
    }

    /// Returns whether one run's screen input must wait for a fresh observation.
    ///
    /// A run that owes a fresh screenshot refuses every screen input whatever
    /// the generation comparison says, until a new decision binds a successful
    /// built-in screenshot. Otherwise the run's decision must still match the
    /// screen's current generation.
    #[must_use]
    pub fn screen_input_is_stale(&self, run: Id, computer: Id, bot: Id) -> bool {
        self.observation_required(run) || self.screen_observation_is_stale(run, computer, bot)
    }

    /// Returns whether one step's reply was recorded before the handoff its
    /// run resumed from.
    ///
    /// Such a reply's Computer calls were chosen before the User changed the
    /// screen, so a resume of that step does not run them. A reply recorded
    /// after the handoff is the Model's post-handoff decision: the observation
    /// guard, not the handoff, decides what it may run.
    #[must_use]
    pub fn is_pre_handoff_reply(&self, run: Id, step: u32) -> bool {
        if !self.handoff_runs.contains(&run) {
            return false;
        }
        let Some(since) = self.handoff_since.get(&run) else {
            return true;
        };
        self.reply_seqs
            .get(&(run, step))
            .is_none_or(|seq| seq < since)
    }

    /// Returns the sentence a resumed run reads on its first request, without
    /// consuming it.
    #[must_use]
    pub fn resume_note(&self, run: Id) -> Option<&str> {
        self.resume_notes.get(&run).map(String::as_str)
    }

    /// Takes the sentence a resumed run reads on its first request.
    pub fn take_resume_note(&mut self, run: Id) -> Option<String> {
        self.resume_notes.remove(&run)
    }

    /// Returns a run of one Bot whose approved action has not started yet.
    ///
    /// Such a run is ready to resume; see [`State::is_resumable`].
    #[must_use]
    pub fn resumable_run(&self, bot: Id) -> Option<&RunView> {
        self.runs
            .values()
            .filter(|run| run.bot == bot && self.is_resumable(run))
            .min_by_key(|run| run.seq)
    }

    /// Returns a run of one Bot that waits on a denied approval.
    #[must_use]
    pub fn denied_run(&self, bot: Id) -> Option<&RunView> {
        self.runs
            .values()
            .filter(|run| run.bot == bot && run.status == RunStatus::Waiting)
            .filter(|run| {
                self.latest_approval(run.id)
                    .is_some_and(|approval| approval.decided == Some(false))
            })
            .min_by_key(|run| run.seq)
    }

    /// Returns a File in a Conversation the User can read.
    #[must_use]
    pub fn owned_file(&self, file: Id, owner: Id) -> Option<&FileView> {
        self.files
            .iter()
            .find(|view| view.id == file && self.reads_conversation(view.chat, owner))
    }

    /// Returns a File of a Chat.
    #[must_use]
    pub fn file_of(&self, chat: Id, file: Id) -> Option<&FileView> {
        self.files
            .iter()
            .find(|view| view.id == file && view.chat == chat)
    }

    /// Returns the Space's default Model.
    #[must_use]
    pub fn default_model(&self) -> Option<&ModelView> {
        self.models.values().find(|model| model.is_default)
    }

    /// Returns whether a User who joins without a Bot receives one.
    #[must_use]
    pub fn welcome_bot(&self) -> bool {
        self.welcome_bot_setting.unwrap_or(true)
    }

    /// Returns the Space's Desktop quotas, or the deployment defaults.
    #[must_use]
    pub fn desktop_limits(&self, defaults: (u32, u32)) -> (u32, u32) {
        self.desktop_quotas.unwrap_or(defaults)
    }

    /// Returns a Chat's Messages after a cursor.
    ///
    /// Every Message stays in the array; the one a compaction ends at carries
    /// `compacted: true` so a reader sees where the summary starts, and
    /// carries that summary as `compacted_summary`.
    #[must_use]
    pub fn messages_of(&self, chat: Id, from: Option<Seq>) -> Vec<MessageView> {
        let after = from.unwrap_or(Seq::ZERO);
        self.messages
            .iter()
            .filter(|message| message.chat == chat && message.seq > after)
            .map(|message| {
                let boundary = if self.groups.contains_key(&chat) {
                    None
                } else {
                    self.compaction(chat)
                };
                let at_boundary = boundary.is_some_and(|view| view.up_to_seq == message.seq);
                MessageView {
                    compacted: Some(at_boundary),
                    compacted_summary: boundary
                        .filter(|_| at_boundary)
                        .map(|view| view.summary.clone()),
                    ..message.clone()
                }
            })
            .collect()
    }

    /// Returns one Thread of a Group.
    #[must_use]
    pub fn thread(&self, group: Id, root: Id) -> Option<&ThreadView> {
        self.group_threads
            .get(&group)
            .and_then(|threads| threads.get(&root))
    }

    /// Returns a Group's Threads, most recently active first.
    #[must_use]
    pub fn threads_of(&self, group: Id) -> Vec<ThreadSummary> {
        let mut threads = self
            .group_threads
            .get(&group)
            .map(|threads| threads.values().collect::<Vec<_>>())
            .unwrap_or_default();
        threads.sort_by(|left, right| {
            right
                .last_activity_seq
                .cmp(&left.last_activity_seq)
                .then_with(|| right.id.cmp(&left.id))
        });
        threads
            .into_iter()
            .map(|thread| ThreadSummary {
                thread: thread.clone(),
                status: self.thread_status(group, thread.id),
            })
            .collect()
    }

    /// Returns the state a Thread's Runs project.
    fn thread_status(&self, group: Id, thread: Id) -> ChatStatus {
        let mut waiting = false;
        let mut working = false;
        for run in self.runs.values().filter(|run| run.chat == group) {
            if !matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            ) {
                continue;
            }
            if self
                .messages
                .iter()
                .find(|message| message.id == run.message)
                .is_none_or(|message| message.thread_id != Some(thread))
            {
                continue;
            }
            if run.status == RunStatus::Waiting {
                waiting = true;
            } else {
                working = true;
            }
        }
        if waiting {
            ChatStatus::Waiting
        } else if working {
            ChatStatus::Working
        } else {
            let latest = self
                .runs
                .values()
                .filter(|run| run.chat == group)
                .filter(|run| {
                    self.messages
                        .iter()
                        .find(|message| message.id == run.message)
                        .is_some_and(|message| message.thread_id == Some(thread))
                })
                .max_by_key(|run| run.seq);
            if latest.is_some_and(|run| run.status == RunStatus::Failed) {
                ChatStatus::Failed
            } else {
                ChatStatus::Idle
            }
        }
    }

    /// Returns a Chat's current compaction boundary, when it has one.
    #[must_use]
    pub fn compaction(&self, chat: Id) -> Option<&CompactionView> {
        self.compactions
            .iter()
            .find_map(|((entry_chat, thread, _), view)| {
                (*entry_chat == chat && thread.is_none()).then_some(view)
            })
    }

    /// Returns a Group Thread's current compaction boundary for one Bot.
    #[must_use]
    pub fn thread_compaction(&self, chat: Id, thread: Id, bot: Id) -> Option<&CompactionView> {
        self.compactions.get(&(chat, Some(thread), bot))
    }

    /// Returns a Chat's Files after a cursor.
    #[must_use]
    pub fn files_of(&self, chat: Id, from: Option<Seq>) -> Vec<&FileView> {
        let after = from.unwrap_or(Seq::ZERO);
        self.files
            .iter()
            .filter(|file| file.chat == chat && file.seq > after)
            .collect()
    }

    /// Returns the runs of a Chat that still hold it: queued, running, or
    /// waiting, in the record's order.
    ///
    /// A finished or stopped run holds nothing.
    #[must_use]
    pub fn chat_active_runs(&self, chat: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.chat == chat
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs
    }

    /// Returns the runs of a Bot that wait in its queue or work, in the
    /// record's order. A run waiting for an approval is not active: it does
    /// not hold the queue.
    #[must_use]
    pub fn active_runs(&self, bot: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot && matches!(run.status, RunStatus::Queued | RunStatus::Running)
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs
    }

    /// Builds the Model history for a Chat between two cursors.
    ///
    /// The span starts after `after` and ends at `until`, both inclusive of
    /// the text a request already projects: a compaction replaces everything
    /// up to its boundary with one summary, so the Messages after it are the
    /// ones a request reads.
    #[must_use]
    pub fn history_between(&self, chat: Id, after: Seq, until: Seq) -> Vec<(Author, String)> {
        self.messages
            .iter()
            .filter(|message| message.chat == chat && message.seq > after && message.seq <= until)
            .filter(|message| speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Builds the Model history for a Chat, oldest first.
    ///
    /// A Message that carries a File ends with a line that names the File, so
    /// the Model can take it into its Workspace. A Message that carries only
    /// a Card says nothing the Model could read, so it is left out.
    #[must_use]
    pub fn history(&self, chat: Id) -> Vec<(Author, String)> {
        self.messages
            .iter()
            .filter(|message| message.chat == chat)
            .filter(|message| speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Returns what the Model reads for one Message.
    pub(crate) fn model_text(&self, message: &MessageView) -> String {
        self.message_text(&message.text, message.file)
    }

    /// Renders Message text and an optional File the way the Model reads it.
    pub(crate) fn message_text(&self, text: &str, file_id: Option<Id>) -> String {
        let Some(file) = file_id.and_then(|file| self.files.iter().find(|view| view.id == file))
        else {
            return text.to_owned();
        };
        let line = format!(
            "[File id={} name={:?} type={} size={}]",
            file.id, file.name, file.media_type, file.size
        );
        if text.trim().is_empty() {
            line
        } else {
            format!("{text}\n\n{line}")
        }
    }
}

/// Whether a Message says anything the Model could read.
///
/// A Card is presentation. A Message that carries only a Card would become an
/// empty turn in the Model's history, so the history leaves it out; a Message
/// with text or a File beside its Card is kept.
pub(crate) fn speaks_to_the_model(message: &MessageView) -> bool {
    message.file.is_some() || !message.text.trim().is_empty() || message.card.is_none()
}

impl Projection for State {
    fn apply(&mut self, event: &Event) -> Result<(), String> {
        let data = event
            .kind
            .decode(&event.data)
            .map_err(|error| error.to_string())?;
        match data {
            EventData::UserJoined(data) => users::apply_joined(self, event, data)?,
            EventData::UserRemoved(data) => users::apply_removed(self, event, data)?,
            EventData::UserUpdated(data) => users::apply_updated(self, event, data)?,
            EventData::InvitationChanged(_) => users::apply_invitation_changed()?,
            EventData::SpaceUpdated(data) => users::apply_space_updated(self, event, data)?,
            EventData::SpaceQuotasUpdated(data) => {
                users::apply_space_quotas_updated(self, event, data)?
            }
            EventData::UserTransferred(data) => users::apply_transferred(self, event, data)?,
            EventData::ProviderAdded(data) => providers::apply_added(self, data)?,
            EventData::ProviderKeyReplaced(data) => providers::apply_key_replaced(self, data)?,
            EventData::BotCreated(data) => bots::apply_created(self, event, data)?,
            EventData::BotMoved(data) => bots::apply_moved(self, data)?,
            EventData::BotUpdated(data) => bots::apply_updated(self, data)?,
            EventData::BotRenamed(data) => bots::apply_renamed(self, data)?,
            EventData::BotAccessChanged(data) => bots::apply_access_changed(self, event, data)?,
            EventData::BotDeleted(data) => bots::apply_deleted(self, event, data)?,
            EventData::ProviderModelsUpdated(data) => providers::apply_models_updated(self, data)?,
            EventData::ProviderRemoved(data) => providers::apply_removed(self, data)?,
            EventData::ComputerCreated(data) => computers::apply_created(self, data)?,
            EventData::ComputerUpdated(data) => computers::apply_updated(self, event, data)?,
            EventData::ComputerRenamed(data) => computers::apply_renamed(self, event, data)?,
            EventData::ComputerDeleted(data) => computers::apply_deleted(self, event, data)?,
            EventData::ChatCreated(data) => chats::apply_created(self, data)?,
            EventData::GroupCreated(data) => groups::apply_created(self, event, data)?,
            EventData::GroupMemberAdded(data) => groups::apply_member_added(self, event, data)?,
            EventData::GroupMemberRemoved(data) => groups::apply_member_removed(self, event, data)?,
            EventData::GroupGrantSet(data) => groups::apply_grant_set(self, event, data)?,
            EventData::GroupGrantRevoked(data) => groups::apply_grant_revoked(self, event, data)?,
            EventData::GroupBotSubscriptionSet(data) => {
                groups::apply_subscription_set(self, event, data)?
            }
            EventData::GroupDeleted(data) => groups::apply_deleted(self, event, data)?,
            EventData::GroupStateChanged(_) => {}
            EventData::GroupBoardSet(data) => board::apply_group_board_set(self, event, data)?,
            EventData::TaskCreated(data) => board::apply_created(self, event, data)?,
            EventData::TaskUpdated(data) => board::apply_updated(self, event, data)?,
            EventData::TaskStateChanged(data) => board::apply_state_changed(self, event, data)?,
            EventData::BoardCreated(data) => board::apply_board_created(self, event, data)?,
            EventData::BoardUpdated(data) => board::apply_board_updated(self, event, data)?,
            EventData::BoardDeleted(data) => board::apply_board_deleted(self, event, data)?,
            EventData::NotificationMuted(data) => {
                let Author::User(author) = event.author else {
                    return Err("a notification mute is written by a User".to_owned());
                };
                if author != data.user || !self.users.contains_key(&author) {
                    return Err("a User changes only their own notification mute".to_owned());
                }
                // Replay records the preference, not today's access. A later
                // membership or access change can make the scope harmless;
                // it must never make an already committed event unappliable.
                self.notification_mutes
                    .insert((data.user, data.scope), data.muted);
            }
            EventData::UserInFlightMode(data) => {
                let Author::User(author) = event.author else {
                    return Err("an in-flight mode is written by a User".to_owned());
                };
                if author != data.user || !self.users.contains_key(&author) {
                    return Err("a User changes only their own in-flight mode".to_owned());
                }
                self.in_flight_modes.insert(data.user, data.in_flight_mode);
            }
            EventData::UserPrimaryBotSet(data) => {
                let Author::User(author) = event.author else {
                    return Err("a Primary Bot is chosen by a User".to_owned());
                };
                if author != data.user || !self.users.contains_key(&author) {
                    return Err("a User chooses only their own Primary Bot".to_owned());
                }
                self.primary_bot_initialized.insert(data.user);
                match data.bot {
                    Some(bot) => {
                        if self
                            .bots
                            .get(&bot)
                            .is_some_and(|known| known.owner == data.user)
                        {
                            self.primary_bots.insert(data.user, bot);
                        } else {
                            // The pointer decides an entry point, not a right.
                            // A made-up one, or one whose Bot a race removed
                            // first, leaves the slot empty instead of failing
                            // the whole record on replay.
                            self.primary_bots.remove(&data.user);
                        }
                    }
                    None => {
                        self.primary_bots.remove(&data.user);
                    }
                }
            }
            EventData::FileAdded(data) => chats::apply_file_added(self, event, data)?,
            EventData::PageCreated(data) => pages::apply_created(self, event, data)?,
            EventData::PageSaved(data) => pages::apply_saved(self, event, data)?,
            EventData::PageRenamed(data) => pages::apply_renamed(self, event, data)?,
            EventData::PageAccessChanged(data) => pages::apply_access_changed(self, event, data)?,
            EventData::PageDeleted(data) => pages::apply_deleted(self, event, data)?,
            EventData::PageTransferred(data) => pages::apply_transferred(self, event, data)?,
            EventData::PageArchived(data) => pages::apply_archived(self, event, data)?,
            EventData::MessageAdded(data) => chats::apply_message_added(self, event, data)?,
            EventData::RunQueued(data) => runs::apply_queued(self, event, data)?,
            EventData::RunStarted(data) => runs::apply_started(self, event, data)?,
            EventData::RunContext(data) => runs::apply_context(self, event, data)?,
            EventData::RunAccess(data) => runs::apply_access(self, event, data)?,
            EventData::RunFinished(data) => runs::apply_finished(self, event, data)?,
            EventData::RunStep(data) => runs::apply_step(self, event, data)?,
            EventData::ActionStarted(data) => runs::apply_action_started(self, event, data)?,
            EventData::ActionFinished(data) => runs::apply_action_finished(self, event, data)?,
            EventData::RunReply(data) => runs::apply_reply(self, event, data)?,
            EventData::RunSteered(data) => runs::apply_steered(self, event, data)?,
            EventData::ApprovalRequested(data) => approvals::apply_requested(self, event, data)?,
            EventData::ApprovalDecided(data) => approvals::apply_decided(self, event, data)?,
            EventData::ApprovalExpired(data) => approvals::apply_expired(self, event, data)?,
            EventData::RuleAdded(data) => approvals::apply_rule_added(self, event, data)?,
            EventData::RuleRemoved(data) => approvals::apply_rule_removed(self, event, data)?,
            EventData::SkillAdded(data) => skills::apply_added(self, event, data)?,
            EventData::SkillRemoved(data) => skills::apply_removed(self, data)?,
            EventData::BotSkillEnabled(data) => skills::apply_bot_enabled(self, data)?,
            EventData::BotSkillDisabled(data) => skills::apply_bot_disabled(self, data)?,
            EventData::McpServerAdded(data) => mcp::apply_added(self, event, data)?,
            EventData::McpServerUpdated(data) => mcp::apply_updated(self, event, data)?,
            EventData::McpServerRemoved(data) => mcp::apply_removed(self, data)?,
            EventData::BotMcpEnabled(data) => mcp::apply_bot_enabled(self, data)?,
            EventData::BotMcpDisabled(data) => mcp::apply_bot_disabled(self, data)?,
            EventData::PluginInstalled(data) => plugins::apply_installed(self, event, data)?,
            EventData::PluginReported(data) => plugins::apply_reported(self, data)?,
            EventData::PluginRemoved(data) => plugins::apply_removed(self, data)?,
            EventData::PluginEnabled(data) => plugins::apply_enabled(self, data)?,
            EventData::PluginDisabled(data) => plugins::apply_disabled(self, data)?,
            EventData::MemoryAdded(data) => memory::apply_added(self, event, data)?,
            EventData::MemoryRemoved(data) => memory::apply_removed(self, event, data)?,
            EventData::MemoryAnswered(data) => memory::apply_answered(self, event, data)?,
            EventData::ChatCompacted(data) => chats::apply_compacted(self, event, data)?,
            EventData::RunWaiting(data) => runs::apply_waiting(self, event, data)?,
            EventData::RunResumed(data) => runs::apply_resumed(self, event, data)?,
            EventData::ScreenControl(data) => runs::apply_screen_control(self, event, data)?,
            EventData::RunPlanned(data) => runs::apply_planned(self, event, data)?,
            EventData::VaultRequested(data) => vault::apply_requested(self, event, data)?,
            EventData::VaultSaved(data) => vault::apply_saved(self, event, data)?,
            EventData::VaultAnswered(data) => vault::apply_answered(self, event, data)?,
            EventData::VaultDeclined(data) => vault::apply_declined(self, event, data)?,
            EventData::CredentialExpired(data) => vault::apply_expired(self, event, data)?,
            EventData::VaultRemoved(data) => vault::apply_removed(self, event, data)?,
            EventData::VaultUsed(data) => vault::apply_used(self, event, data)?,
            EventData::VaultUpdated(data) => vault::apply_updated(self, event, data)?,
            EventData::QuestionRequested(data) => questions::apply_requested(self, event, data)?,
            EventData::QuestionDecided(data) => questions::apply_decided(self, event, data)?,
            EventData::QuestionExpired(data) => questions::apply_expired(self, event, data)?,
            EventData::StandingWorkAdded(data) => standing::apply_added(self, event, data)?,
            EventData::StandingWorkUpdated(data) => standing::apply_updated(self, event, data)?,
            EventData::StandingWorkRemoved(data) => standing::apply_removed(self, event, data)?,
            EventData::StandingWorkFired(data) => standing::apply_fired(self, event, data)?,
            EventData::StandingWorkFingerprint(data) => {
                standing::apply_fingerprint(self, event, data)?
            }
            EventData::StandingWorkAutoPaused(data) => {
                standing::apply_auto_paused(self, event, data)?
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests;
