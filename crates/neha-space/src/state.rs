//! The in-process projection of the record.
//!
//! A Space rebuilds this state by replaying its record. Commands append
//! events, then apply the same events to keep the projection current.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;
use ts_rs::TS;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngExt as _;

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{
    ActionStatus, ApprovalReason, ApprovalScope, Author, BotAccess, CardData, Caution,
    ComputerSharing, Event, EventData, FULL_ACCESS_CONSENT_VERSION, McpScope, McpTransport,
    PAGE_CARD_KIND, PageCardReference, PlanEntry, PlanState, RuleEffect, RunReply, RunResumeReason,
    RunWaitReason, ScreenControlAction, SkillLibrary, TakeoverAnswer,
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

use crate::model::Usage;
use crate::store::Projection;

mod pages;
mod providers;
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
    /// The skills its owner enabled for it.
    #[serde(default)]
    pub skills: Vec<Id>,
    /// The MCP servers its owner enabled for it.
    #[serde(default)]
    pub mcps: Vec<Id>,
    /// The picture the User chose, if any; absent leaves it to the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<neha::surface::BotPicture>,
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
    pub member: neha::record::GroupMemberRef,
    /// The User who added a Bot; absent for the Group Owner and User members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<Id>,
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
    /// The Group's members in record order.
    pub members: Vec<GroupMemberView>,
    /// The Group's projected state.
    #[serde(default)]
    pub status: ChatStatus,
    /// The Runs the Group currently follows.
    #[serde(default)]
    pub active_runs: Vec<GroupRunSummary>,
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

/// The runs one Chat follows, for the state the projection shows.
///
/// The index holds what the state needs and nothing per run that ended: the
/// oldest run waiting for an approval, the oldest queued or working run, and
/// whether the last run event that ended a run ended it in failure. A Space
/// with a long record therefore keeps one index entry per Chat, not one per
/// run, and projecting an event reads no earlier run.
#[derive(Debug, Default)]
struct ChatRuns {
    /// The runs that wait for an approval, oldest first.
    waiting: BTreeSet<(Seq, Id)>,
    /// The runs that are queued or working, oldest first.
    working: BTreeSet<(Seq, Id)>,
    /// Whether the latest event that ended a run in this Chat failed it.
    ///
    /// The flag follows the record's order, not a run's place in the queue:
    /// a later success does not hide an earlier failure and a newer failure
    /// outlives an older success until the next run begins.
    failed: bool,
}

impl ChatRuns {
    /// Follows a run at its current state.
    fn follow(&mut self, run: Id, seq: Seq, status: RunStatus) {
        let entry = (seq, run);
        match status {
            RunStatus::Waiting => {
                self.working.remove(&entry);
                self.waiting.insert(entry);
            }
            RunStatus::Queued | RunStatus::Running => {
                self.waiting.remove(&entry);
                self.working.insert(entry);
            }
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {
                self.waiting.remove(&entry);
                self.working.remove(&entry);
                self.failed = status == RunStatus::Failed;
            }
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
    /// The Message this one replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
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
    /// The Message that started it.
    pub message: Id,
    /// The cursor of the event that queued it.
    pub seq: Seq,
    /// The cursor of the event that started it, when it started.
    #[serde(skip)]
    pub started: Option<Seq>,
    /// Its status.
    pub status: RunStatus,
    /// The Bot's reply Message, when it succeeded.
    pub reply: Option<Id>,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The approval the run waits on, while it is undecided.
    pub approval: Option<Id>,
    /// The credential request the run waits to resume from, while its entry is
    /// saved and its tool call not yet answered.
    pub vault_request: Option<Id>,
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
    /// The Bot that asked.
    pub bot: Id,
    /// The tool the Bot would call.
    pub tool: String,
    /// The cautions the Space recorded.
    pub cautions: Vec<Caution>,
    /// The User whose answer the Approval waits for.
    pub waiting_on: Id,
    /// The answer, once it was given.
    pub decided: Option<bool>,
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
    /// Whether the Bot's tool call is answered.
    pub answered: bool,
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
        !self.saved && !self.declined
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

    /// Returns the binding of a token that is still valid.
    pub fn bot_token(&mut self, token: &str) -> Option<BotToken> {
        let entry = self.bot_tokens.get(token)?.clone();
        if entry.expires <= Instant::now() {
            self.bot_tokens.remove(token);
            return None;
        }

        Some(entry)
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
    /// The runs each Chat follows, so its state is projected from an index
    /// instead of a scan of the record's runs.
    chat_runs: HashMap<Id, ChatRuns>,
    /// The Messages, in cursor order.
    pub messages: Vec<MessageView>,
    /// The Files, in cursor order.
    pub files: Vec<FileView>,
    /// The Pages, by identifier.
    pub pages: HashMap<Id, PageRecord>,
    /// The runs, by identifier.
    pub runs: HashMap<Id, RunView>,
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
    /// Each Chat's current compaction boundary. A later compaction replaces
    /// the entry; the events it replaced stay in the record.
    pub compactions: HashMap<Id, CompactionView>,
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

    /// Returns whether a User belongs to a Group.
    #[must_use]
    pub fn user_in_group(&self, group: Id, account: Id) -> bool {
        self.groups.get(&group).is_some_and(|group| {
            group.members.iter().any(|member| {
                matches!(member.member, neha::record::GroupMemberRef::User { id } if id == account)
            })
        })
    }

    /// Returns a Group the User currently belongs to.
    #[must_use]
    pub fn reads_group(&self, group: Id, account: Id) -> Option<&GroupView> {
        self.groups
            .get(&group)
            .filter(|_| self.user_in_group(group, account))
    }

    /// Returns whether an Account may read a Chat or Group.
    #[must_use]
    pub fn reads_conversation(&self, conversation: Id, account: Id) -> bool {
        self.reads_chat(conversation, account).is_some()
            || self.reads_group(conversation, account).is_some()
    }

    /// Returns whether a User may start work for a Bot in a Conversation.
    #[must_use]
    pub fn can_act_in_conversation(&self, conversation: Id, bot: Id, account: Id) -> bool {
        if self.can_use_bot(bot, account).is_none() {
            return false;
        }
        if let Some(chat) = self.chats.get(&conversation) {
            return chat.owner == account && chat.bot == bot;
        }
        self.groups.get(&conversation).is_some_and(|group| {
            self.user_in_group(conversation, account)
                && group.members.iter().any(|member| {
                    matches!(member.member, neha::record::GroupMemberRef::Bot { id } if id == bot)
                })
        })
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
            .filter(|page| page.access.allows(page.owner, account))
    }

    /// Returns the Pages one Bot hosts that the account may read.
    #[must_use]
    pub fn pages_for(&self, bot: Id, account: Id) -> Vec<PageSummaryView> {
        let mut pages: Vec<PageSummaryView> = self
            .pages
            .values()
            .map(|record| &record.view)
            .filter(|page| page.bot == bot && page.access.allows(page.owner, account))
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

    /// Returns a Bot the User may use, whether it owns it or was allowed it.
    #[must_use]
    pub fn can_use_bot(&self, bot: Id, account: Id) -> Option<&BotView> {
        self.bots
            .get(&bot)
            .filter(|bot| bot.access.allows(bot.owner, account))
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
                bot: view.bot,
                tool: view.tool.clone(),
                cautions: view.cautions.clone(),
                waiting_on: view.acting,
                decided: view.decided,
                can_answer: view.acting == account
                    && view.decided.is_none()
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
            // A Group is not part of this build's state: only the entry's
            // author reads it.
            MemoryScope::Group => false,
        }
    }

    /// Returns the replies the record holds for one run.
    #[must_use]
    pub fn run_replies(&self, run: Id) -> &[RunReply] {
        self.replies.get(&run).map_or(&[], Vec::as_slice)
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

    /// Returns whether a run may resume: its approval was allowed, the
    /// approved action has not started, and the step it waits in has not
    /// completed; or its credential request was saved and the record does not
    /// hold the answer yet.
    ///
    /// An answer the run stood aside under no longer selects the approval
    /// path: the wait recorded its call as skipped, and the step's own record
    /// keeps that skip once `RunStep` removed the wait's interim list. The run
    /// then continues through the handoff recovery like any other resume of
    /// that wait, and a later start never dispatches the approved action.
    #[must_use]
    pub fn is_resumable(&self, run: &RunView) -> bool {
        run.status == RunStatus::Running
            && (self.saved_vault_request(run.id).is_some()
                || self.latest_approval(run.id).is_some_and(|approval| {
                    approval.decided == Some(true)
                        && !run
                            .actions
                            .iter()
                            .any(|action| action.id == approval.action)
                        && !run.steps.iter().any(|step| step.index == approval.step)
                        && !self.wait_skips.get(&run.id).is_some_and(|skipped| {
                            skipped
                                .iter()
                                .any(|skip| skip.answers(approval.index, &approval.call))
                        })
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

    /// Returns a File in a Chat the User owns.
    #[must_use]
    pub fn owned_file(&self, file: Id, owner: Id) -> Option<&FileView> {
        self.files
            .iter()
            .find(|view| view.id == file && self.reads_chat(view.chat, owner).is_some())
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
        let boundary = self.compaction(chat);
        self.messages
            .iter()
            .filter(|message| message.chat == chat && message.seq > after)
            .map(|message| {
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

    /// Returns a Chat's current compaction boundary, when it has one.
    #[must_use]
    pub fn compaction(&self, chat: Id) -> Option<&CompactionView> {
        self.compactions.get(&chat)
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
    /// A finished or stopped run holds nothing. A send that redirects a Chat
    /// reads this list to find the work in progress and the queue behind it.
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

    /// Shows the state a Chat's runs project.
    ///
    /// The oldest waiting run wins, then the oldest queued or working one.
    /// With neither, the latest event that ended a run decides: a failed run
    /// leaves the Chat failed until the next run begins, and any other end
    /// leaves it idle.
    fn project_chat_view(&mut self, chat: Id) {
        let (status, active_run) = match self.chat_runs.get(&chat) {
            Some(runs) => {
                if let Some((_, run)) = runs.waiting.first() {
                    (ChatStatus::Waiting, Some(*run))
                } else if let Some((_, run)) = runs.working.first() {
                    (ChatStatus::Working, Some(*run))
                } else if runs.failed {
                    (ChatStatus::Failed, None)
                } else {
                    (ChatStatus::Idle, None)
                }
            }
            None => (ChatStatus::Idle, None),
        };
        // The plan belongs to the Run the Chat follows, and only a plan the
        // Run holds now counts: an empty list is a cleared plan.
        let plan = active_run
            .and_then(|run| self.runs.get(&run))
            .and_then(|run| {
                let total = run.plan.len();
                (total > 0).then(|| PlanProgress {
                    done: run
                        .plan
                        .iter()
                        .filter(|entry| entry.state == PlanState::Done)
                        .count(),
                    total,
                })
            });
        // Why the run the Chat follows stands aside, when it does: the wait
        // is live state, so a Chat whose run waits for an approval names none.
        let waiting = active_run
            .and_then(|run| self.runs.get(&run))
            .and_then(|run| run.waiting.clone());
        let Some(view) = self.chats.get_mut(&chat) else {
            return;
        };
        view.status = status;
        view.active_run = active_run;
        view.plan = plan;
        view.waiting = waiting;
    }

    /// Shows the Runs a Group currently follows.
    fn project_group_view(&mut self, group: Id) {
        let status = match self.chat_runs.get(&group) {
            Some(runs) if runs.waiting.first().is_some() => ChatStatus::Waiting,
            Some(runs) if runs.working.first().is_some() => ChatStatus::Working,
            Some(runs) if runs.failed => ChatStatus::Idle,
            _ => ChatStatus::Idle,
        };
        let active_runs = self
            .chat_active_runs(group)
            .into_iter()
            .map(|run| GroupRunSummary {
                run: run.id,
                bot: run.bot,
                status: run.status,
                plan: (!run.plan.is_empty()).then(|| PlanProgress {
                    done: run
                        .plan
                        .iter()
                        .filter(|entry| entry.state == PlanState::Done)
                        .count(),
                    total: run.plan.len(),
                }),
            })
            .collect();
        if let Some(view) = self.groups.get_mut(&group) {
            view.status = status;
            view.active_runs = active_runs;
        }
    }

    /// Follows a run that just began; a new run clears the Chat's failure.
    fn begin_run(&mut self, run: Id) {
        self.project_run_status(run, true);
    }

    /// Follows a run whose status changed.
    fn follow_run(&mut self, run: Id) {
        self.project_run_status(run, false);
    }

    /// Follows a run's current state in its Chat's projection.
    fn project_run_status(&mut self, run: Id, clears_failure: bool) {
        let Some(view) = self.runs.get(&run) else {
            return;
        };
        let (chat, seq, status) = (view.chat, view.seq, view.status);
        let runs = self.chat_runs.entry(chat).or_default();
        if clears_failure {
            runs.failed = false;
        }
        runs.follow(run, seq, status);
        if self.chats.contains_key(&chat) {
            self.project_chat_view(chat);
        } else if self.groups.contains_key(&chat) {
            self.project_group_view(chat);
        }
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
        let Some(file) = message
            .file
            .and_then(|file| self.files.iter().find(|view| view.id == file))
        else {
            return message.text.clone();
        };
        let line = format!(
            "[File id={} name={:?} type={} size={}]",
            file.id, file.name, file.media_type, file.size
        );
        if message.text.trim().is_empty() {
            line
        } else {
            format!("{}\n\n{line}", message.text)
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
            EventData::UserJoined(data) => {
                let Author::User(id) = event.author else {
                    return Err("a joined User must author the event".to_owned());
                };
                let role = data.role();
                if self.users.contains_key(&id) {
                    return Err("a User joined the record twice".to_owned());
                }
                if role.owns() && self.users.values().any(|user| user.role.owns()) {
                    return Err("the record already has a Space Owner".to_owned());
                }
                let joined = UserView {
                    id,
                    display_name: data.display_name,
                    role,
                    authenticator: false,
                };
                self.users.insert(id, joined);
                self.user_order.push(id);
            }
            EventData::UserUpdated(data) => {
                let Author::User(actor) = event.author else {
                    return Err("a role change must be authored by a User".to_owned());
                };
                if !self
                    .users
                    .get(&actor)
                    .is_some_and(|actor| actor.role.owns())
                {
                    return Err("only the Space Owner changes a role".to_owned());
                }
                let Some(user) = self.users.get_mut(&data.user) else {
                    return Err("no such User".to_owned());
                };
                if user.role == neha::role::Role::Owner {
                    return Err("the Space Owner's role changes only by transfer".to_owned());
                }
                user.role = data.role;
            }
            // An invitation lives in the identity tables, not the record; the
            // event only says the pending invitation moved. An Admin's clients
            // refresh it, and the projection holds nothing to change.
            EventData::InvitationChanged(_) => {}
            EventData::SpaceUpdated(data) => {
                let Author::User(actor) = event.author else {
                    return Err("a Space setting must be authored by a User".to_owned());
                };
                if !self
                    .users
                    .get(&actor)
                    .is_some_and(|user| user.role.administers())
                {
                    return Err(
                        "only the Space Owner or an Admin changes the Space's settings".to_owned(),
                    );
                }
                self.welcome_bot_setting = Some(data.welcome_bot);
            }
            EventData::SpaceQuotasUpdated(data) => {
                let Author::User(actor) = event.author else {
                    return Err("Desktop quotas must be authored by a User".to_owned());
                };
                if !self
                    .users
                    .get(&actor)
                    .is_some_and(|user| user.role.administers())
                {
                    return Err(
                        "only the Space Owner or an Admin changes the Space's settings".to_owned(),
                    );
                }
                self.desktop_quotas = Some((data.desktops_per_user, data.desktops_per_space));
            }
            EventData::UserTransferred(data) => {
                let Author::User(owner) = event.author else {
                    return Err("a transfer must be authored by a User".to_owned());
                };
                if !self.users.get(&owner).is_some_and(|user| user.role.owns()) {
                    return Err("only the Space Owner transfers the Space".to_owned());
                }
                if data.to == owner {
                    return Err("the Space cannot transfer to its Owner".to_owned());
                }
                if !self.users.contains_key(&data.to) {
                    return Err("no such User".to_owned());
                }
                // The target becomes the Owner before the outgoing Owner
                // becomes an Admin, so the projection never holds no Owner.
                self.users
                    .get_mut(&data.to)
                    .expect("the target was just checked")
                    .role = neha::role::Role::Owner;
                self.users
                    .get_mut(&owner)
                    .expect("the author was just checked")
                    .role = neha::role::Role::Admin;
            }
            EventData::ProviderAdded(data) => providers::apply_added(self, data)?,
            EventData::ProviderKeyReplaced(data) => providers::apply_key_replaced(self, data)?,
            EventData::BotCreated(data) => {
                let computer = self
                    .computers
                    .get(&data.computer)
                    .ok_or("a Bot is created on an existing Computer")?;
                if computer.sharing == ComputerSharing::Exclusive
                    && self.bots.values().any(|bot| bot.computer == data.computer)
                {
                    return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
                }
                self.bots.insert(
                    data.bot,
                    BotView {
                        id: data.bot,
                        owner: data.owner,
                        access: BotAccess::OwnerOnly,
                        name: data.name,
                        computer: data.computer,
                        chat: data.chat,
                        created: event.at,
                        full_access: false,
                        grants: Vec::new(),
                        thinking: data.thinking,
                        model: data.model,
                        skills: Vec::new(),
                        mcps: Vec::new(),
                        picture: data.picture,
                    },
                );
                self.screen_moved_from.remove(&data.bot);
            }
            EventData::BotMoved(data) => {
                let Some(current) = self.bots.get(&data.bot) else {
                    return Err("a moved Bot must exist".to_owned());
                };
                if current.computer != data.from {
                    return Err("a move starts from the Bot's Computer".to_owned());
                }
                let target = self
                    .computers
                    .get(&data.to)
                    .ok_or("a move goes to an existing Computer")?;
                let occupied = self
                    .bots
                    .values()
                    .any(|bot| bot.computer == data.to && bot.id != data.bot);
                let exclusive = target.sharing == ComputerSharing::Exclusive;
                let Some(bot) = self.bots.get_mut(&data.bot) else {
                    return Err("a moved Bot must exist".to_owned());
                };
                if exclusive && occupied {
                    return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
                }
                bot.computer = data.to;
                // The end of the screen's control follows this event, and it
                // belongs to the screen the Bot left.
                self.screen_moved_from.insert(data.bot, data.from);
            }
            EventData::BotUpdated(data) => {
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("an updated Bot must exist")?;
                if let Some(full_access) = data.full_access {
                    // Full access widened the record without a versioned
                    // answer before this rule: such a record replays as
                    // granted, and only the owner's new explicit answer turns
                    // it on again.
                    let consented = data
                        .full_access_version
                        .is_some_and(|version| version == FULL_ACCESS_CONSENT_VERSION);
                    bot.full_access = full_access && consented;
                }
                if let Some(grants) = data.grants {
                    bot.grants = grants;
                }
                if data.reset_model {
                    bot.model = None;
                }
                if let Some(model) = data.model {
                    bot.model = Some(model);
                }
                if data.reset_thinking {
                    bot.thinking = None;
                }
                if let Some(thinking) = data.thinking {
                    bot.thinking = Some(thinking);
                }
            }
            EventData::BotRenamed(data) => {
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("a renamed Bot must exist")?;
                bot.name = data.name;
            }
            EventData::BotAccessChanged(data) => {
                let Author::User(author) = event.author else {
                    return Err("a Bot's access must be authored by a User".to_owned());
                };
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("a Bot whose access changed must exist")?;
                if author != bot.owner {
                    return Err("only a Bot's owner changes its access".to_owned());
                }
                bot.access = data.access;
            }
            EventData::ProviderModelsUpdated(data) => providers::apply_models_updated(self, data)?,
            EventData::ProviderRemoved(data) => providers::apply_removed(self, data)?,
            EventData::ComputerCreated(data) => {
                let kind = data.kind.as_str().to_owned();
                let local = kind == "local";
                // A Hosted Computer always runs in the Space's own sandbox;
                // only a real machine's handshake can tell what it serves.
                let sandboxed = (kind == "hosted").then_some(true);
                // A record written before sharing was recorded has no
                // sharing. Its Hosted Computers held one Bot each, and its
                // Local Computers could already hold several.
                let sharing = data.sharing.unwrap_or(if kind == "hosted" {
                    ComputerSharing::Exclusive
                } else {
                    ComputerSharing::Shared
                });
                let name = if data.name.is_empty() {
                    if data.space {
                        "Space Computer"
                    } else {
                        "Computer"
                    }
                    .to_owned()
                } else {
                    data.name
                };
                self.computers.insert(
                    data.computer,
                    ComputerView {
                        id: data.computer,
                        owner: data.owner,
                        kind,
                        online: true,
                        workspace: data.workspace,
                        name,
                        sharing,
                        space: data.space,
                        // The record does not know how this Space runs Hosted
                        // Computers; the view overlays the capability.
                        screen: false,
                        // The record does not know the worker's runtime phase
                        // either; the view overlays it.
                        asleep: false,
                        starting: false,
                        // A Local Computer declares what it serves at its
                        // handshake; a Hosted Computer serves neither grants
                        // nor full access.
                        supports_grants: local,
                        supports_full_access: local,
                        sandboxed,
                    },
                );
                self.computer_order.push(data.computer);
            }
            EventData::ComputerUpdated(data) => {
                let computer = self
                    .computers
                    .get(&data.computer)
                    .ok_or("an updated Computer must exist")?;
                if !matches!(event.author, Author::User(author) if author == computer.owner) {
                    return Err("a Computer update comes from its owner".to_owned());
                }
                if computer.kind != "hosted" {
                    return Err("only a Hosted Computer changes sharing".to_owned());
                }
                if computer.space && data.sharing == ComputerSharing::Exclusive {
                    return Err("the Space Computer stays shared".to_owned());
                }
                if data.sharing == ComputerSharing::Exclusive
                    && self
                        .bots
                        .values()
                        .filter(|bot| bot.computer == data.computer)
                        .count()
                        > 1
                {
                    return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
                }
                let computer = self
                    .computers
                    .get_mut(&data.computer)
                    .ok_or("an updated Computer must exist")?;
                computer.sharing = data.sharing;
            }
            EventData::ComputerRenamed(data) => {
                let computer = self
                    .computers
                    .get(&data.computer)
                    .ok_or("a renamed Desktop must exist")?;
                if !matches!(event.author, Author::User(author) if author == computer.owner) {
                    return Err("a Desktop rename comes from its owner".to_owned());
                }
                if computer.kind != "hosted" {
                    return Err("only a Hosted Computer is renamed".to_owned());
                }
                if computer.space {
                    return Err("the Space Computer cannot be renamed".to_owned());
                }
                let computer = self
                    .computers
                    .get_mut(&data.computer)
                    .ok_or("a renamed Desktop must exist")?;
                computer.name = data.name;
            }
            EventData::ComputerDeleted(data) => {
                let computer = self
                    .computers
                    .get(&data.computer)
                    .ok_or("a deleted Computer must exist")?;
                if !matches!(event.author, Author::User(author) if author == computer.owner) {
                    return Err("a Computer deletion comes from its owner".to_owned());
                }
                if self.bots.values().any(|bot| bot.computer == data.computer) {
                    return Err("a Computer with Bots cannot be deleted".to_owned());
                }
                self.computers.remove(&data.computer);
                self.computer_order
                    .retain(|computer| *computer != data.computer);
            }
            EventData::ChatCreated(data) => {
                // A Chat belongs to its User: the Bot must exist, the Chat's
                // owner must be one it allows, and one User has at most one
                // Chat with one Bot.
                let bot = self
                    .bots
                    .get(&data.bot)
                    .ok_or("a Chat must belong to an existing Bot")?;
                if !bot.access.allows(bot.owner, data.owner) {
                    return Err("a Chat's User must be allowed by its Bot".to_owned());
                }
                if self.chats.contains_key(&data.chat) {
                    return Err("a Chat is created once".to_owned());
                }
                if self
                    .chats
                    .values()
                    .any(|chat| chat.bot == data.bot && chat.owner == data.owner)
                {
                    return Err("a User has at most one Chat with a Bot".to_owned());
                }
                self.chats.insert(
                    data.chat,
                    ChatView {
                        id: data.chat,
                        owner: data.owner,
                        bot: data.bot,
                        status: ChatStatus::Idle,
                        active_run: None,
                        plan: None,
                        waiting: None,
                    },
                );
                self.chat_runs.insert(data.chat, ChatRuns::default());
            }
            EventData::GroupCreated(data) => {
                let Author::User(owner) = event.author else {
                    return Err("a Group must be created by a User".to_owned());
                };
                if owner != data.owner || !self.users.contains_key(&owner) {
                    return Err("a Group's creator is its Group Owner".to_owned());
                }
                if data.name.is_empty()
                    || data.name.len() > 80
                    || data.name.chars().any(char::is_control)
                {
                    return Err(
                        "a Group needs a bounded name without control characters".to_owned()
                    );
                }
                if self.groups.contains_key(&data.group) {
                    return Err("a Group is created once".to_owned());
                }
                self.groups.insert(
                    data.group,
                    GroupView {
                        id: data.group,
                        owner,
                        name: data.name,
                        members: vec![GroupMemberView {
                            member: neha::record::GroupMemberRef::User { id: owner },
                            added_by: None,
                        }],
                        status: ChatStatus::Idle,
                        active_runs: Vec::new(),
                    },
                );
                self.group_order.push(data.group);
            }
            EventData::GroupMemberAdded(data) => {
                let Author::User(adder) = event.author else {
                    return Err("a Group member is added by a User".to_owned());
                };
                if data.added_by != adder {
                    return Err("a Group member's adder is its author".to_owned());
                }
                let group = self
                    .groups
                    .get(&data.group)
                    .cloned()
                    .ok_or("a Group member joins an existing Group")?;
                if !self.user_in_group(data.group, adder) || !self.users.contains_key(&adder) {
                    return Err("only a Group member adds a member".to_owned());
                }
                if group
                    .members
                    .iter()
                    .any(|member| member.member == data.member)
                {
                    return Err("a Group member is added once".to_owned());
                }
                let added_by = match data.member {
                    neha::record::GroupMemberRef::User { id } => {
                        if adder != group.owner {
                            return Err("only the Group Owner adds a User".to_owned());
                        }
                        if !self.users.contains_key(&id) {
                            return Err("a Group User must exist".to_owned());
                        }
                        for member in &group.members {
                            if let neha::record::GroupMemberRef::Bot { id: bot } = member.member
                                && self.can_use_bot(bot, id).is_none()
                            {
                                return Err(
                                    "every Group User must be allowed to use every Bot".to_owned()
                                );
                            }
                        }
                        None
                    }
                    neha::record::GroupMemberRef::Bot { id } => {
                        let bot = self.bots.get(&id).ok_or("a Group Bot must exist")?;
                        if group
                            .members
                            .iter()
                            .filter(|member| {
                                matches!(member.member, neha::record::GroupMemberRef::Bot { .. })
                            })
                            .count()
                            >= 10
                        {
                            return Err("a Group holds at most ten Bots".to_owned());
                        }
                        for member in &group.members {
                            if let neha::record::GroupMemberRef::User { id: user } = member.member
                                && !bot.access.allows(bot.owner, user)
                            {
                                return Err(
                                    "every Group User must be allowed to use every Bot".to_owned()
                                );
                            }
                        }
                        Some(adder)
                    }
                };
                if let Some(group) = self.groups.get_mut(&data.group) {
                    group.members.push(GroupMemberView {
                        member: data.member,
                        added_by,
                    });
                }
            }
            EventData::GroupMemberRemoved(data) => {
                let Author::User(remover) = event.author else {
                    return Err("a Group member is removed by a User".to_owned());
                };
                if data.removed_by != remover {
                    return Err("a Group member's remover is its author".to_owned());
                }
                let group = self
                    .groups
                    .get(&data.group)
                    .cloned()
                    .ok_or("a Group member leaves an existing Group")?;
                let removed = group
                    .members
                    .iter()
                    .find(|member| member.member == data.member)
                    .cloned()
                    .ok_or("a removed member must belong to the Group")?;
                match data.member {
                    neha::record::GroupMemberRef::User { id } => {
                        if remover != group.owner || id == group.owner {
                            return Err("only the Group Owner removes a User member".to_owned());
                        }
                    }
                    neha::record::GroupMemberRef::Bot { id } => {
                        let bot = self.bots.get(&id).ok_or("a Group Bot must exist")?;
                        if remover != group.owner
                            && removed.added_by != Some(remover)
                            && bot.owner != remover
                        {
                            return Err("this User cannot remove the Group Bot".to_owned());
                        }
                    }
                }
                if let Some(group) = self.groups.get_mut(&data.group) {
                    group.members.retain(|member| member.member != data.member);
                }
            }
            EventData::GroupStateChanged(_) => {}
            EventData::FileAdded(data) => {
                if !self.chats.contains_key(&data.chat) && !self.groups.contains_key(&data.chat) {
                    return Err("a File must belong to an existing Conversation".to_owned());
                }
                self.files.push(FileView {
                    id: data.file,
                    chat: data.chat,
                    name: data.name,
                    media_type: data.media_type,
                    size: data.size,
                    sha256: data.sha256,
                    author: event.author,
                    acting: event.acting,
                    at: event.at,
                    seq: event.seq,
                });
            }
            EventData::PageCreated(data) => pages::apply_created(self, event, data)?,
            EventData::PageSaved(data) => pages::apply_saved(self, event, data)?,
            EventData::PageRenamed(data) => pages::apply_renamed(self, event, data)?,
            EventData::PageAccessChanged(data) => pages::apply_access_changed(self, event, data)?,
            EventData::PageDeleted(data) => pages::apply_deleted(self, event, data)?,
            EventData::MessageAdded(data) => {
                if !self.chats.contains_key(&data.chat) && !self.groups.contains_key(&data.chat) {
                    return Err("a Message must belong to an existing Conversation".to_owned());
                }
                if data.reply_to.is_some_and(|reply| {
                    self.messages
                        .iter()
                        .all(|message| message.id != reply || message.chat != data.chat)
                }) {
                    return Err("a Reply must name a Message in the same Conversation".to_owned());
                }
                if data
                    .file
                    .is_some_and(|file| self.file_of(data.chat, file).is_none())
                {
                    return Err("a Message's File must belong to its Chat".to_owned());
                }
                if data
                    .card
                    .as_ref()
                    .and_then(|card| card.file)
                    .is_some_and(|file| self.file_of(data.chat, file).is_none())
                {
                    return Err("a Card's File must belong to its Message's Chat".to_owned());
                }
                if let Some(card) = &data.card
                    && card.kind == PAGE_CARD_KIND
                {
                    let Some(input) = &card.input else {
                        return Err("a Page Card must name its Page".to_owned());
                    };
                    let reference: PageCardReference = serde_json::from_value(input.clone())
                        .map_err(|_| "a Page Card must name its Page and version".to_owned())?;
                    let page = self
                        .pages
                        .get(&reference.page)
                        .ok_or("a Page Card must name an existing Page")?;
                    if reference.version == 0 || reference.version > page.view.current_version {
                        return Err("a Page Card must name a saved Page version".to_owned());
                    }
                }
                self.messages.push(MessageView {
                    id: data.message,
                    chat: data.chat,
                    author: event.author,
                    acting: event.acting,
                    text: data.text,
                    file: data.file,
                    card: data.card,
                    at: event.at,
                    seq: event.seq,
                    run: data.run,
                    runs: data.runs,
                    mentions: data.mentions,
                    all_bots: data.all_bots,
                    reply_to: data.reply_to,
                    compacted: Some(false),
                    compacted_summary: None,
                });
            }
            EventData::RunQueued(data) => {
                let acting = event.acting.ok_or("a run names the User it acts for")?;
                if !self.bots.contains_key(&data.bot) {
                    return Err("a queued run must belong to an existing Bot".to_owned());
                }
                if let Some(chat) = self.chats.get(&data.chat) {
                    if chat.bot != data.bot || chat.owner != acting {
                        return Err("a queued Chat run acts for its User with its Bot".to_owned());
                    }
                } else if !self.can_act_in_conversation(data.chat, data.bot, acting) {
                    return Err("a queued Group run needs a member and its Bot Access".to_owned());
                }
                self.runs.insert(
                    data.run,
                    RunView {
                        id: data.run,
                        chat: data.chat,
                        bot: data.bot,
                        acting,
                        command: data.command,
                        settles_command: data.settles_command,
                        message: data.message,
                        seq: event.seq,
                        started: None,
                        status: RunStatus::Queued,
                        reply: None,
                        usage: None,
                        error: None,
                        approval: None,
                        vault_request: None,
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
                self.begin_run(data.run);
            }
            EventData::RunStarted(data) => {
                let acting = event.acting.ok_or("a run names the User it acts for")?;
                let computer = self.bots.get(&data.bot).map(|bot| bot.computer);
                match self.runs.entry(data.run) {
                    Entry::Occupied(mut run) => {
                        run.get_mut().status = RunStatus::Running;
                        run.get_mut().started = Some(event.seq);
                        run.get_mut().computer = computer;
                    }
                    // A record this version wrote before it queued runs holds only
                    // the start event; it still creates the run it started.
                    Entry::Vacant(run) => {
                        run.insert(RunView {
                            id: data.run,
                            chat: data.chat,
                            bot: data.bot,
                            acting,
                            command: data.command,
                            settles_command: true,
                            message: data.message,
                            seq: event.seq,
                            started: Some(event.seq),
                            status: RunStatus::Running,
                            reply: None,
                            usage: None,
                            error: None,
                            approval: None,
                            vault_request: None,
                            cwd: None,
                            cwd_writable: false,
                            once_grant: None,
                            computer,
                            access: None,
                            steps: Vec::new(),
                            actions: Vec::new(),
                            plan: Vec::new(),
                            waiting: None,
                        });
                    }
                }
                self.begin_run(data.run);
            }
            EventData::RunContext(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a run context must belong to a queued run")?;
                if run.status != RunStatus::Queued {
                    return Err("a run context is recorded before the run starts".to_owned());
                }
                run.cwd = Some(data.working_dir);
                run.cwd_writable = data.writable;
            }
            EventData::RunAccess(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a run's access must belong to a started run")?;
                if run.started.is_none() {
                    return Err("a run's access is recorded after it starts".to_owned());
                }
                if run.access.is_some() {
                    return Err("a run's access is recorded once".to_owned());
                }
                run.access = Some(AccessView {
                    full_access: data.full_access,
                    grants: data.grants,
                    cwd_writable: data.cwd_writable,
                });
            }
            EventData::RunFinished(data) => {
                self.recovered_runs.remove(&data.run);
                self.final_recovered_runs.remove(&data.run);
                // A token lives only while its run does.
                self.bot_tokens.retain(|_, token| token.run != data.run);
                // A finished run never resumes, so the per-call plan lists a
                // replay would read are dead weight: the run keeps the newest
                // list for `run_show`.
                self.plan_writes.retain(|(run, _, _), _| *run != data.run);
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a finished run must have started")?;
                run.status = data.status;
                run.reply = data.reply;
                run.usage = data.usage;
                run.error = data.error;
                run.approval = None;
                run.vault_request = None;
                run.waiting = None;
                // A finished run never resumes, so its live decision binding
                // and the screenshots it never finished are dead weight.
                self.run_decisions.remove(&data.run);
                if let Some(run) = self.runs.get(&data.run) {
                    for action in &run.actions {
                        self.screenshot_generations.remove(&action.id);
                    }
                }
                self.resume_notes.remove(&data.run);
                self.handoff_runs.remove(&data.run);
                self.handoff_since.remove(&data.run);
                self.handoff_observed.remove(&data.run);
                self.observation_required.remove(&data.run);
                self.wait_skips.remove(&data.run);
                self.run_observations.remove(&data.run);
                self.reply_seqs.retain(|(run, _), _| *run != data.run);
                self.follow_run(data.run);
            }
            EventData::RunStep(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a step must belong to a started run")?;
                run.steps.push(StepView {
                    index: data.step,
                    usage: data.usage,
                    tool_calls: data.tool_calls,
                    skipped: data.skipped,
                });
                // The step's own record now holds every skipped call, so the
                // interim list a wait recorded is no longer needed.
                self.wait_skips.remove(&data.run);
                // A guarded step that recorded the screenshot it needed is
                // the one step the guard covers: the next Model decision may
                // act on what it sees.
                if self.handoff_runs.contains(&data.run) && self.handoff_observed.remove(&data.run)
                {
                    self.handoff_runs.remove(&data.run);
                    self.handoff_since.remove(&data.run);
                }
            }
            EventData::ActionStarted(data) => {
                // A script action carries the identity the Space dispatched,
                // resolved before it started. A call that never runs has none,
                // so it never consumes the first-run consent; a record written
                // before identities existed has none either.
                let acting = event.acting;
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("an action must belong to a started run")?;
                let group = self.groups.contains_key(&run.chat);
                run.once_grant = None;
                // The action start checkpoints the calls the step already
                // skipped before it: a restart before the step completes reads
                // them at their positions instead of matching their tools
                // against later actions.
                if !data.skipped.is_empty() {
                    self.wait_skips.insert(data.run, data.skipped.clone());
                }
                if !group
                    && let (Some(skill), Some(script), Some(acting)) =
                        (data.skill, data.script.clone(), acting)
                {
                    self.script_runs.insert((run.bot, acting, skill, script));
                }
                if !group && let (Some(server), Some(acting)) = (data.server, acting) {
                    self.mcp_calls
                        .insert((run.bot, acting, server, data.tool.clone()));
                }
                let screenshot = data.server.is_none() && data.tool == tools::SCREENSHOT;
                run.actions.push(ActionView {
                    id: data.action,
                    step: data.step,
                    tool: data.tool,
                    arguments: data.arguments.clone(),
                    server: data.server,
                    skill: data.skill,
                    script: data.script,
                    script_sha256: data.script_sha256,
                    finished: false,
                    status: ActionStatus::Unknown,
                    output: String::new(),
                    truncated: false,
                    omitted_bytes: 0,
                    error: None,
                    image: None,
                });
                // Every action carries the observation its reply was decided
                // from: a restart replays the binding the dispatch checks
                // against.
                self.run_decisions.insert(data.run, data.decision);
                // A screenshot shows the screen as it was when the action
                // started, so the generation it records is the one in force now
                // and not the one a later result lands at.
                if screenshot {
                    let pair = run.computer.map(|computer| (computer, run.bot));
                    if let Some(pair) = pair {
                        let generation = self.screen_generations.get(&pair).copied().unwrap_or(0);
                        self.screenshot_generations.insert(data.action, generation);
                    }
                }
            }
            EventData::ActionFinished(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a finished action must belong to a started run")?;
                let pair = run.computer.map(|computer| (computer, run.bot));
                let action = run
                    .actions
                    .iter_mut()
                    .find(|action| action.id == data.action)
                    .ok_or("a finished action must have started")?;
                action.finished = true;
                action.status = data.status;
                action.output = data.output;
                action.truncated = data.truncated;
                action.omitted_bytes = data.omitted_bytes;
                action.error = data.error;
                let recorded_image = data.image.is_some();
                action.image = data.image;
                // A fresh screenshot of the built-in tool, with the picture
                // the record keeps, is the observation a handoff resume asked
                // for: after it the run may act on what it sees. A failed
                // screenshot, and a server's tool that merely shares the name,
                // leave the guard on.
                let screenshot = data.server.is_none()
                    && data.tool == tools::SCREENSHOT
                    && data.status == neha::record::ActionStatus::Succeeded
                    && recorded_image;
                if screenshot && self.handoff_runs.contains(&data.run) {
                    // The observation is recorded, but the reply that asked
                    // the input without it is still running: the guard clears
                    // when the step completes.
                    self.handoff_observed.insert(data.run);
                }
                // The picture shows the screen as the generation it was taken
                // at holds it: a screenshot whose result lands after a control
                // change or resume keeps the look it took, so the change makes
                // it stale.
                let started_at = self.screenshot_generations.remove(&data.action);
                if screenshot && let Some(pair) = pair {
                    let generation = started_at
                        .or_else(|| self.screen_generations.get(&pair).copied())
                        .unwrap_or(0);
                    self.run_observations.insert(data.run, generation);
                }
                // The record says whether this action's refusal left the run
                // owing a fresh look, so a restart refuses every later screen
                // input until a new decision binds a screenshot.
                if data.observation_required {
                    self.observation_required.insert(data.run);
                }
            }
            EventData::RunReply(data) => {
                let run = self
                    .runs
                    .get(&data.run)
                    .ok_or("a reply must belong to a started run")?;
                let pair = run.computer.map(|computer| (computer, run.bot));
                // The reply records the observation the Model decided from, so
                // its dispatch and a replay judge the screen against the same
                // look.
                self.run_decisions.insert(data.run, data.decision);
                // A decision that bound the run's last picture while the screen
                // still stood at that picture's generation is the fresh look a
                // refused input asked for. A handoff between that decision and
                // the reply keeps the requirement on: the reply acted on a
                // screen the User changed.
                if let Some(pair) = pair
                    && let Some(observed) = self.run_observations.get(&data.run).copied()
                    && data.decision == Some(observed)
                    && observed == self.screen_generation(pair.0, pair.1)
                {
                    self.observation_required.remove(&data.run);
                }
                self.reply_seqs.insert((data.run, data.step), event.seq);
                self.replies.entry(data.run).or_default().push(data);
            }
            EventData::ApprovalRequested(data) => {
                // A server-served call names its server in the Computer field,
                // because no Computer runs it; every other card names the one
                // the action runs on.
                if let Some(server) = data.server
                    && self.mcp(server).is_none()
                {
                    return Err("an approval must name a connected server".to_owned());
                }
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("an approval must belong to a started run")?;
                if !matches!(run.status, RunStatus::Queued | RunStatus::Running) {
                    return Err("an approval must belong to a working run".to_owned());
                }
                let target = data.server.is_some() || run.computer == Some(data.computer);
                if data.bot != run.bot
                    || data.chat != run.chat
                    || data.acting != run.acting
                    || !target
                {
                    return Err(
                        "an approval must name its run's Bot, Chat, Computer, and User".to_owned(),
                    );
                }
                if data.ambiguous && data.reason != ApprovalReason::Rule {
                    return Err("only a rule ask can be ambiguous".to_owned());
                }
                if data.ambiguous && data.rule.is_some() {
                    return Err("an ambiguous approval names no rule".to_owned());
                }
                if self
                    .approvals
                    .iter()
                    .any(|view| view.approval == data.approval)
                {
                    return Err("an approval is recorded once".to_owned());
                }
                run.status = RunStatus::Waiting;
                run.approval = Some(data.approval);
                // The card shows the directory the run works in, so the User
                // answers knowing where the action lands. A record written
                // before runs named a directory has none to project.
                let cwd = run.cwd.clone();
                self.approvals.push(ApprovalView {
                    approval: data.approval,
                    run: data.run,
                    bot: data.bot,
                    computer: data.computer,
                    chat: data.chat,
                    acting: data.acting,
                    action: data.action,
                    index: data.index,
                    step: data.step,
                    call: data.call,
                    tool: data.tool,
                    arguments: data.arguments,
                    summary: data.summary,
                    reason: data.reason,
                    ambiguous: data.ambiguous,
                    rule: data.rule,
                    lasting_scope: data.lasting_scope,
                    server: data.server,
                    skill: data.skill,
                    script: data.script,
                    script_sha256: data.script_sha256,
                    grant_folder: data.grant_folder,
                    cwd,
                    cautions: data.cautions,
                    decided: None,
                    handoff: data.handoff,
                    seq: event.seq,
                });
                // The card records the calls its step skipped before it, so
                // the allowed resume reads them at their positions.
                if !data.skipped.is_empty() {
                    self.wait_skips.insert(data.run, data.skipped.clone());
                }
                // The card parks the reply its action belongs to, so the
                // allowed resume rechecks the screen against the observation
                // the Model decided from.
                self.run_decisions.insert(data.run, data.decision);
                self.follow_run(data.run);
            }
            EventData::ApprovalDecided(data) => {
                let position = self
                    .approvals
                    .iter()
                    .position(|view| view.approval == data.approval)
                    .ok_or("a decided approval must have been requested")?;
                if self.approvals[position].decided.is_some() {
                    return Err("an approval is decided once".to_owned());
                }
                if self.approvals[position].run != data.run {
                    return Err("a decided approval must name its run".to_owned());
                }
                if self.approvals[position].acting != data.user
                    || event.acting != Some(data.user)
                    || !matches!(event.author, Author::User(author) if author == data.user)
                {
                    return Err("an approval is answered by its acting User".to_owned());
                }
                let (allow, reason, bot, acting, computer, scope, chat) = {
                    let approval = &mut self.approvals[position];
                    approval.decided = Some(data.allow);

                    (
                        data.allow,
                        approval.reason,
                        approval.bot,
                        approval.acting,
                        approval.computer,
                        approval.grant_folder.clone(),
                        approval.chat,
                    )
                };
                let group = self.groups.contains_key(&chat);
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a decided approval must belong to a started run")?;
                if run.approval == Some(data.approval) {
                    run.approval = None;
                }
                if allow {
                    run.status = RunStatus::Running;
                    if !group && reason == ApprovalReason::FirstUseLocal {
                        self.first_use_allowed.insert((bot, acting, computer));
                    }
                    if !group && reason == ApprovalReason::FirstScreenUse {
                        // The answer covers every later screen action of the
                        // run it was given in, whether or not it also lasts.
                        // A lasting answer's rules carry the consent for
                        // later runs.
                        self.screen_runs.insert(data.run);
                    }
                    if reason == ApprovalReason::Grant {
                        // The owner answered a grant card, which names the
                        // Bot, the folder, and the machine: that also answers
                        // the first use of this machine.
                        if !group {
                            self.first_use_allowed.insert((bot, acting, computer));
                        }
                        // The folder is allowed for the action this answer
                        // resumed, whether or not the answer also lasts for
                        // later runs. A lasting answer updates the Bot, which
                        // the run's pinned access deliberately ignores.
                        run.once_grant = scope;
                    }
                }
                self.follow_run(data.run);
            }
            EventData::RuleAdded(data) => {
                if !self.bots.contains_key(&data.bot) {
                    return Err("a rule must belong to an existing Bot".to_owned());
                }
                if event.acting != Some(data.user)
                    || !matches!(event.author, Author::User(author) if author == data.user)
                {
                    return Err("a rule is made by its User".to_owned());
                }
                if self.rules.iter().any(|rule| rule.rule == data.rule) {
                    return Err("a rule is recorded once".to_owned());
                }
                self.rules.push(RuleView {
                    rule: data.rule,
                    bot: data.bot,
                    user: data.user,
                    effect: data.effect,
                    tool: data.tool,
                    command_prefix: data.command_prefix,
                    path_prefix: data.path_prefix,
                    server: data.server,
                    skill: data.skill,
                    script: data.script,
                    screen: data.screen,
                    seq: event.seq,
                });
            }
            EventData::RuleRemoved(data) => {
                if event.acting != Some(data.user)
                    || !matches!(event.author, Author::User(author) if author == data.user)
                {
                    return Err("a rule is removed by the User who removed it".to_owned());
                }
                let position = self
                    .rules
                    .iter()
                    .position(|rule| rule.rule == data.rule)
                    .ok_or("a removed rule must exist")?;
                // `user` names the remover, not the maker: a Bot's owner may
                // remove a rule another User made.
                if self.rules[position].bot != data.bot {
                    return Err("a removed rule must name its Bot".to_owned());
                }
                self.rules.remove(position);
            }
            EventData::SkillAdded(data) => {
                let Author::User(by) = event.author else {
                    return Err("a skill is added by a User".to_owned());
                };
                match data.library {
                    SkillLibrary::Bot if !self.bots.contains_key(&data.bot.unwrap_or_default()) => {
                        return Err("a Bot's skill belongs to an existing Bot".to_owned());
                    }
                    SkillLibrary::Space if data.bot.is_some() => {
                        return Err("the Space's skill belongs to no Bot".to_owned());
                    }
                    _ => {}
                }
                let library = data.bot.unwrap_or_default();
                if self.skills.iter().any(|view| {
                    view.library == data.library
                        && view.bot.unwrap_or_default() == library
                        && view.name == data.name
                }) {
                    return Err("a library holds one skill under each name".to_owned());
                }
                self.skills.push(SkillView {
                    id: data.skill,
                    plugin: data.plugin,
                    library: data.library,
                    bot: data.bot,
                    name: data.name,
                    description: data.description,
                    body: data.body,
                    scripts: data.scripts,
                    by,
                    seq: event.seq,
                });
            }
            EventData::SkillRemoved(data) => {
                let position = self
                    .skills
                    .iter()
                    .position(|view| view.id == data.skill)
                    .ok_or("a removed skill must exist")?;
                self.skills.remove(position);
                for bot in self.bots.values_mut() {
                    bot.skills.retain(|skill| *skill != data.skill);
                }
            }
            EventData::BotSkillEnabled(data) => {
                if !self.bots.contains_key(&data.bot) {
                    return Err("an enabled skill belongs to an existing Bot".to_owned());
                }
                let Some(skill) = self.skill(data.skill) else {
                    return Err("an enabled skill must exist".to_owned());
                };
                if skill.library == SkillLibrary::Bot && skill.bot != Some(data.bot) {
                    return Err("a Bot enables only its own skills and the Space's".to_owned());
                }
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("an enabled skill belongs to an existing Bot")?;
                if !bot.skills.contains(&data.skill) {
                    bot.skills.push(data.skill);
                }
            }
            EventData::BotSkillDisabled(data) => {
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("a disabled skill belongs to an existing Bot")?;
                let position = bot
                    .skills
                    .iter()
                    .position(|skill| *skill == data.skill)
                    .ok_or("a disabled skill must be enabled")?;
                bot.skills.remove(position);
            }
            EventData::McpServerAdded(data) => {
                let Author::User(by) = event.author else {
                    return Err("an MCP server is connected by a User".to_owned());
                };
                if by != data.by {
                    return Err("an MCP server is connected by its account".to_owned());
                }
                if self.mcps.len() >= MAX_MCP_SERVERS {
                    return Err(format!(
                        "a Space connects at most {MAX_MCP_SERVERS} MCP servers"
                    ));
                }
                if self.mcps.iter().any(|view| view.name == data.name) {
                    return Err("a Space holds one MCP server under each name".to_owned());
                }
                match data.scope {
                    McpScope::User if data.user != Some(data.by) => {
                        return Err("a User connects a server for themselves".to_owned());
                    }
                    // Who may connect a Space's server is the command's rule;
                    // the projection only keeps what the record says.
                    _ => {}
                }
                self.mcps.push(McpServerView {
                    server: data.server,
                    plugin: data.plugin,
                    headers: data.headers,
                    name: data.name,
                    url: data.url,
                    command: data.command,
                    args: data.args,
                    env: data.env,
                    cwd: data.cwd,
                    data_cwd: data.data_cwd,
                    scope: data.scope,
                    user: data.user,
                    by,
                    seq: event.seq,
                });
            }
            EventData::McpServerUpdated(data) => {
                let Author::User(by) = event.author else {
                    return Err("an MCP server is updated by a User".to_owned());
                };
                let position = self
                    .mcps
                    .iter()
                    .position(|view| view.server == data.server)
                    .ok_or("an updated server must exist")?;
                // The event's `scope` describes the credential change for the
                // event stream's visibility only: it is never the server's own
                // scope. The server's scope and user are decided by the
                // `neha.mcp.server.added` event that put this view here, so
                // this arm must not (and cannot) change either of them: a
                // member's personal credential attaching to a Space server
                // leaves both untouched.
                if let Some(url) = data.url {
                    // Only the account that connected a server changes where
                    // it points. Any User may attach their own credential to
                    // the Space's server, which records this update without a
                    // URL.
                    if self.mcps[position].by != by {
                        return Err(
                            "only the account that connected a server changes its address"
                                .to_owned(),
                        );
                    }
                    self.mcps[position].url = Some(url);
                }
            }
            EventData::McpServerRemoved(data) => {
                // Keep what a cleanup that names only the server needs before
                // the view leaves. A removal of a server the projection does
                // not hold leaves the index alone: a replay of the same removal
                // is then idempotent, and a historical record's odd shape does
                // not fail the whole projection.
                if let Some(position) = self.mcps.iter().position(|view| view.server == data.server)
                {
                    let name = self.mcps[position].name.clone();
                    let scope = self.mcps[position].scope;
                    let user = self.mcps[position].user;
                    self.removed_mcps
                        .insert(data.server, RemovedMcpView { name, scope, user });
                    self.mcps.remove(position);
                    for bot in self.bots.values_mut() {
                        bot.mcps.retain(|server| *server != data.server);
                    }
                }
            }
            EventData::BotMcpEnabled(data) => {
                if !self.bots.contains_key(&data.bot) {
                    return Err("an enabled server belongs to an existing Bot".to_owned());
                }
                if self.mcp(data.server).is_none() {
                    return Err("an enabled server must exist".to_owned());
                }
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("an enabled server belongs to an existing Bot")?;
                if !bot.mcps.contains(&data.server) {
                    bot.mcps.push(data.server);
                }
            }
            EventData::BotMcpDisabled(data) => {
                let bot = self
                    .bots
                    .get_mut(&data.bot)
                    .ok_or("a disabled server belongs to an existing Bot")?;
                let position = bot
                    .mcps
                    .iter()
                    .position(|server| *server == data.server)
                    .ok_or("a disabled server must be enabled")?;
                bot.mcps.remove(position);
            }
            EventData::PluginInstalled(data) => {
                if self.plugins.iter().any(|view| view.name == data.name) {
                    return Err("a Space holds one package under each name".to_owned());
                }
                self.plugins.push(PluginView {
                    plugin: data.plugin,
                    name: data.name,
                    version: data.version,
                    digest: data.digest,
                    commit: data.commit,
                    source: data.source,
                    enabled: true,
                    servers: data.servers,
                    skills: data.skills,
                    skipped: Vec::new(),
                    seq: event.seq,
                });
            }
            EventData::PluginReported(data) => {
                let view = self
                    .plugins
                    .iter_mut()
                    .find(|view| view.plugin == data.plugin)
                    .ok_or("a reported package must exist")?;
                view.skipped = data.skipped;
            }
            EventData::PluginRemoved(data) => {
                let position = self
                    .plugins
                    .iter()
                    .position(|view| view.plugin == data.plugin)
                    .ok_or("a removed package must exist")?;
                let removed = self.plugins.remove(position);
                self.mcps
                    .retain(|server| !removed.servers.contains(&server.server));
                self.skills
                    .retain(|skill| !removed.skills.contains(&skill.id));
                for bot in self.bots.values_mut() {
                    bot.mcps.retain(|server| !removed.servers.contains(server));
                    bot.skills.retain(|skill| !removed.skills.contains(skill));
                }
            }
            EventData::PluginEnabled(data) => {
                let plugin = self
                    .plugins
                    .iter_mut()
                    .find(|view| view.plugin == data.plugin)
                    .ok_or("an enabled package must exist")?;
                plugin.enabled = true;
            }
            EventData::PluginDisabled(data) => {
                let plugin = self
                    .plugins
                    .iter_mut()
                    .find(|view| view.plugin == data.plugin)
                    .ok_or("a disabled package must exist")?;
                plugin.enabled = false;
            }
            EventData::MemoryAdded(data) => {
                let owner = self
                    .bots
                    .get(&data.bot)
                    .map(|bot| bot.owner)
                    .ok_or("a memory entry must belong to an existing Bot")?;
                if !matches!(event.author, Author::Bot(author) if author == data.bot) {
                    return Err("a memory entry is written by its Bot".to_owned());
                }
                if event.acting != Some(data.acting) {
                    return Err("a memory entry names the User the Bot acts for".to_owned());
                }
                // The scope follows from the conversation the entry was
                // written in: the owner's entries are `owner`, and a User's
                // entries live in that User's own Chat with the Bot.
                match data.scope {
                    MemoryScope::Owner => {
                        if data.acting != owner {
                            return Err("an owner entry is written for the Bot's owner".to_owned());
                        }
                    }
                    MemoryScope::User => {
                        let Some(scope) = data.scope_id else {
                            return Err("a user entry names its Chat".to_owned());
                        };
                        let chat = self
                            .chats
                            .get(&scope)
                            .ok_or("a user entry belongs to one of the Bot's Chats")?;
                        if chat.bot != data.bot {
                            return Err("a user entry belongs to one of the Bot's Chats".to_owned());
                        }
                        if chat.owner != data.acting || data.acting == owner {
                            return Err(
                                "a user entry belongs to the acting User's own Chat".to_owned()
                            );
                        }
                    }
                    MemoryScope::Group => {}
                }
                if self
                    .memories
                    .iter()
                    .any(|entry| entry.memory == data.memory)
                {
                    return Err("a memory entry is recorded once".to_owned());
                }
                // The write replaces only entries the acting User may remove,
                // so a rule cannot be replaced by someone it does not bind.
                for replaced in &data.replaces {
                    let target = self
                        .memories
                        .iter()
                        .find(|entry| entry.memory == *replaced && entry.bot == data.bot)
                        .ok_or("a replaced entry must belong to the Bot's memory")?;
                    if target.superseded {
                        return Err("a replaced entry must still apply".to_owned());
                    }
                    if !target.removable_by(data.acting, owner) {
                        return Err("only the acting User's entries can be replaced".to_owned());
                    }
                }
                for replaced in &data.replaces {
                    if let Some(target) = self
                        .memories
                        .iter_mut()
                        .find(|entry| entry.memory == *replaced)
                    {
                        target.superseded = true;
                        target.superseded_by = Some(data.memory);
                    }
                }
                self.memories.push(MemoryView {
                    memory: data.memory,
                    bot: data.bot,
                    kind: data.kind,
                    scope: data.scope,
                    scope_id: data.scope_id,
                    author: data.author,
                    author_bot: data.author_bot,
                    acting: data.acting,
                    source: data.source,
                    source_kind: data.source_kind,
                    text: data.text,
                    seq: event.seq,
                    superseded: false,
                    superseded_by: None,
                });
            }
            EventData::MemoryRemoved(data) => {
                let position = self
                    .memories
                    .iter()
                    .position(|entry| entry.memory == data.memory)
                    .ok_or("a removed memory entry must exist")?;
                if self.memories[position].superseded {
                    return Err("a removed memory entry must still apply".to_owned());
                }
                let entry = self.memories[position].clone();
                let owner = self
                    .bots
                    .get(&entry.bot)
                    .map(|bot| bot.owner)
                    .ok_or("a memory entry must belong to an existing Bot")?;
                match event.author {
                    // The Bot removes a note it wrote for the User it acts
                    // for; it never removes a rule on its own.
                    Author::Bot(bot) => {
                        if bot != entry.bot {
                            return Err("the Bot removes only its own memory".to_owned());
                        }
                        let acting = event
                            .acting
                            .ok_or("a Bot's removal names the User it acts for")?;
                        if entry.kind != MemoryKind::Note
                            || !entry.author_bot
                            || entry.acting != acting
                        {
                            return Err("a Bot removes only its own note".to_owned());
                        }
                    }
                    Author::User(user) => {
                        let acting = event.acting.unwrap_or(user);
                        if !entry.removable_by(acting, owner) {
                            return Err("only an entry its remover may clear".to_owned());
                        }
                    }
                }
                self.memories.remove(position);
            }
            EventData::MemoryAnswered(data) => {
                let (bot, acting) = self
                    .runs
                    .get(&data.run)
                    .map(|run| (run.bot, run.acting))
                    .ok_or("a memory answer must belong to an existing run")?;
                if !matches!(event.author, Author::Bot(author) if author == bot) {
                    return Err("a memory answer is written by the run's Bot".to_owned());
                }
                if event.acting != Some(acting) {
                    return Err("a memory answer names the User the run acts for".to_owned());
                }
                if data.call.trim().is_empty() {
                    return Err("a memory answer names its call".to_owned());
                }
                if self
                    .memory_answers
                    .insert((data.run, data.step, data.call), data.answer)
                    .is_some()
                {
                    return Err("a memory answer is recorded once".to_owned());
                }
            }
            EventData::ChatCompacted(data) => {
                let chat = self
                    .chats
                    .get(&data.chat)
                    .ok_or("a compaction must belong to an existing Chat")?;
                if chat.bot != data.bot {
                    return Err("a compaction names the Chat's Bot".to_owned());
                }
                let acting = event
                    .acting
                    .ok_or("a compaction names the User the Bot acts for")?;
                if chat.owner != acting {
                    return Err("a compaction is written for the Chat's owner".to_owned());
                }
                if !matches!(event.author, Author::Bot(author) if author == data.bot) {
                    return Err("a compaction is written by the Chat's Bot".to_owned());
                }
                if !self
                    .messages
                    .iter()
                    .any(|message| message.chat == data.chat && message.seq == data.up_to_seq)
                {
                    return Err("a compaction ends at one of the Chat's Messages".to_owned());
                }
                if let Some(current) = self.compactions.get(&data.chat)
                    && data.up_to_seq <= current.up_to_seq
                {
                    return Err("a compaction advances the Chat's boundary".to_owned());
                }
                self.compactions.insert(
                    data.chat,
                    CompactionView {
                        chat: data.chat,
                        bot: data.bot,
                        up_to_seq: data.up_to_seq,
                        summary: data.summary,
                        seq: event.seq,
                    },
                );
            }
            EventData::RunWaiting(data) => {
                let (author, acting) = (event.author, event.acting);
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a wait must belong to a started run")?;
                let answering = data.answer.is_some();
                // The Bot writes the wait it stood aside with; the acting
                // User writes the answer.
                let bot_wait = match (author, acting) {
                    (Author::Bot(bot), Some(user)) => bot == run.bot && user == run.acting,
                    _ => false,
                } && !answering;
                match (author, acting, answering) {
                    (Author::Bot(bot), Some(user), false)
                        if bot == run.bot && user == run.acting => {}
                    (Author::User(answerer), Some(user), true)
                        if answerer == user && user == run.acting => {}
                    _ => {
                        return Err(
                            "a wait is written by the run's Bot or answered by its User".to_owned()
                        );
                    }
                }
                match data.answer {
                    None => {
                        if run.status != RunStatus::Running || run.waiting.is_some() {
                            return Err("a working run stands aside once".to_owned());
                        }
                        run.waiting = Some(RunWaitView {
                            reason: data.reason,
                            text: data.text,
                            answer: None,
                            request: data.request,
                        });
                        run.status = RunStatus::Waiting;
                    }
                    Some(TakeoverAnswer::NotNow) => {
                        // The User declined, or withdrew an acceptance. The
                        // request is answered, and the resume event that
                        // follows clears the wait.
                        let Some(waiting) = run.waiting.as_mut() else {
                            return Err("a declined takeover answers a request".to_owned());
                        };
                        if waiting.reason != RunWaitReason::Takeover
                            || waiting.answer == Some(TakeoverAnswer::NotNow)
                        {
                            return Err("only an answered takeover request is declined".to_owned());
                        }
                        if waiting.request != data.request {
                            return Err("a decline answers the request it names".to_owned());
                        }
                        waiting.answer = Some(TakeoverAnswer::NotNow);
                        run.status = RunStatus::Running;
                    }
                    Some(TakeoverAnswer::TakeControl) => {
                        if data.reason == RunWaitReason::Control {
                            // The User's claim took the screen: the accepted
                            // request becomes a wait for that screen. An old
                            // record converted the wait at the answer itself,
                            // with no request and no second event.
                            let Some(waiting) = run.waiting.as_mut() else {
                                return Err("an accepted takeover answers a request".to_owned());
                            };
                            if waiting.reason != RunWaitReason::Takeover
                                || waiting.answer == Some(TakeoverAnswer::NotNow)
                            {
                                return Err("only an accepted takeover becomes a wait for control"
                                    .to_owned());
                            }
                            if waiting.request != data.request {
                                return Err("a claim names the request it answers".to_owned());
                            }
                            waiting.reason = RunWaitReason::Control;
                            waiting.text = None;
                            waiting.answer = Some(TakeoverAnswer::TakeControl);
                            run.status = RunStatus::Waiting;
                        } else {
                            // The User accepted: the request stays answerable
                            // and visible until a claim for that User takes
                            // the screen.
                            let Some(waiting) = run.waiting.as_mut() else {
                                return Err("an accepted takeover answers a request".to_owned());
                            };
                            if waiting.reason != RunWaitReason::Takeover || waiting.answer.is_some()
                            {
                                return Err(
                                    "only an unanswered takeover request is accepted".to_owned()
                                );
                            }
                            if waiting.request != data.request {
                                return Err("an answer names the request it answers".to_owned());
                            }
                            waiting.answer = Some(TakeoverAnswer::TakeControl);
                            run.status = RunStatus::Waiting;
                        }
                    }
                }
                // The wait records the calls its step skipped before it, so
                // the resume reads them at their positions.
                if !data.skipped.is_empty() {
                    self.wait_skips.insert(data.run, data.skipped.clone());
                }
                // The Bot's wait parks the reply its screen-input calls belong
                // to, so a resume rechecks the screen against the observation
                // the Model decided from.
                if bot_wait {
                    self.run_decisions.insert(data.run, data.decision);
                }
                self.follow_run(data.run);
            }
            EventData::RunResumed(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a resume must belong to a started run")?;
                if !matches!(event.author, Author::Bot(bot) if bot == run.bot)
                    || event.acting != Some(run.acting)
                {
                    return Err(
                        "a resume is written by the run's Bot acting for its User".to_owned()
                    );
                }
                let Some(waiting) = run.waiting.clone() else {
                    return Err("a resumed run stood aside".to_owned());
                };
                let fits = match data.reason {
                    RunResumeReason::Control => {
                        waiting.reason == RunWaitReason::Control && waiting.answer.is_none()
                    }
                    RunResumeReason::TakeoverAccepted => {
                        waiting.reason == RunWaitReason::Control
                            && waiting.answer == Some(TakeoverAnswer::TakeControl)
                    }
                    RunResumeReason::TakeoverDeclined => {
                        waiting.reason == RunWaitReason::Takeover
                            && waiting.answer == Some(TakeoverAnswer::NotNow)
                    }
                };
                if !fits {
                    return Err("a resume names the wait it ends".to_owned());
                }
                run.waiting = None;
                run.status = RunStatus::Running;
                // The resumed run continues through the interrupted-run path:
                // the pump must pick it up, and its first request reads the
                // sentence the resume recorded.
                self.recovered_runs.insert(data.run);
                self.resume_notes.insert(data.run, data.instruction);
                // A User gave a screen back: the run must look again before
                // it acts on what it sees.
                if matches!(
                    data.reason,
                    RunResumeReason::Control | RunResumeReason::TakeoverAccepted
                ) {
                    self.handoff_runs.insert(data.run);
                    self.handoff_since.insert(data.run, event.seq);
                    self.handoff_observed.remove(&data.run);
                    // A resume moves no generation of its own: the claim,
                    // release, expiry, or move that ended the control already
                    // counted it, and the Computer heard that count with the
                    // control notice. The worker and the Space therefore judge
                    // every action against the same number.
                }
                self.follow_run(data.run);
            }
            EventData::ScreenControl(data) => {
                // Who holds a screen's keyboard and mouse is the live state of
                // the screens, which the Space keeps while a viewer is
                // connected. What a replayed projection needs is how many
                // control transitions the screen has had: a picture a run took
                // before one shows a screen a User has changed since.
                let pair = match data.action {
                    ScreenControlAction::Moved => self
                        .screen_moved_from
                        .get(&data.bot)
                        .copied()
                        .map(|from| (from, data.bot)),
                    ScreenControlAction::Claimed
                    | ScreenControlAction::Released
                    | ScreenControlAction::Expired => {
                        self.bots.get(&data.bot).map(|bot| (bot.computer, bot.id))
                    }
                };
                if let Some(pair) = pair {
                    *self.screen_generations.entry(pair).or_default() += 1;
                }
            }
            EventData::RunPlanned(data) => {
                // Every check runs before anything changes: a refused event
                // leaves the projection exactly as it was.
                let run = self
                    .runs
                    .get(&data.run)
                    .ok_or("a plan write must belong to an existing run")?;
                let (bot, acting, status) = (run.bot, run.acting, run.status);
                if status != RunStatus::Running {
                    return Err("a plan write belongs to a running run".to_owned());
                }
                if !matches!(event.author, Author::Bot(author) if author == bot) {
                    return Err("a plan write is written by the run's Bot".to_owned());
                }
                if event.acting != Some(acting) {
                    return Err("a plan write names the User the run acts for".to_owned());
                }
                // The write answers one call the recorded reply asked for,
                // and its list is the one that call asked for: a write for a
                // call that never asked for a plan, a refused call, or a list
                // its arguments do not name is no plan.
                let asked = self.replies.get(&data.run).is_some_and(|replies| {
                    replies.iter().any(|reply| {
                        reply.step == data.step
                            && reply.calls.iter().any(|call| {
                                call.call == data.call
                                    && requested_plan(call)
                                        .is_some_and(|entries| entries == data.entries)
                            })
                    })
                });
                if !asked {
                    return Err("a plan write answers a recorded plan call".to_owned());
                }
                if self
                    .plan_writes
                    .contains_key(&(data.run, data.step, data.call.clone()))
                {
                    return Err("a plan write is recorded once".to_owned());
                }
                self.plan_writes
                    .insert((data.run, data.step, data.call), data.entries.clone());
                let Some(run) = self.runs.get_mut(&data.run) else {
                    return Err("a plan write must belong to an existing run".to_owned());
                };
                run.plan = data.entries;
                let chat = run.chat;
                self.project_chat_view(chat);
            }
            // A request is the run's card: the run stops working until the
            // acting User saves the entry or declines it.
            EventData::VaultRequested(data) => {
                let run = self
                    .runs
                    .get(&data.run)
                    .ok_or("a Vault request must belong to an existing run")?;
                if !matches!(run.status, RunStatus::Queued | RunStatus::Running) {
                    return Err("a Vault request belongs to a working run".to_owned());
                }
                if data.bot != run.bot || data.chat != run.chat || data.acting != run.acting {
                    return Err(
                        "a Vault request must name its run's Bot, Chat, and User".to_owned()
                    );
                }
                if !matches!(event.author, Author::Bot(author) if author == run.bot) {
                    return Err("a Vault request is written by the run's Bot".to_owned());
                }
                if event.acting != Some(run.acting) {
                    return Err("a Vault request names the User the Bot acts for".to_owned());
                }
                if self.vault_requests.contains_key(&data.request) {
                    return Err("a Vault request is recorded once".to_owned());
                }
                // The name identifies an entry to its owner: a request either
                // adds a new name or names the entry it replaces.
                match self.vault_entry_named(data.acting, &data.name) {
                    Some(existing) if data.replace != Some(existing.entry) => {
                        return Err(
                            "a Vault request may replace only the entry it names".to_owned()
                        );
                    }
                    None if data.replace.is_some() => {
                        return Err("a Vault request replaces an entry its owner holds".to_owned());
                    }
                    _ => {}
                }
                let Some(run) = self.runs.get_mut(&data.run) else {
                    return Err("a Vault request must belong to an existing run".to_owned());
                };
                run.status = RunStatus::Waiting;
                run.vault_request = Some(data.request);
                self.vault_requests.insert(
                    data.request,
                    VaultRequestView {
                        request: data.request,
                        run: data.run,
                        chat: data.chat,
                        bot: data.bot,
                        acting: data.acting,
                        step: data.step,
                        index: data.index,
                        call: data.call,
                        kind: data.kind,
                        name: data.name,
                        label: data.label,
                        purpose: data.purpose,
                        replace: data.replace,
                        saved: false,
                        declined: false,
                        answered: false,
                        seq: event.seq,
                    },
                );
                self.follow_run(data.run);
            }
            // A save adds the entry to its owner's Vault and, when a card asked
            // for it, lets the run continue. The value is sealed in the Space's
            // store; no projection ever sees it.
            EventData::VaultSaved(data) => {
                if !self.users.contains_key(&data.owner) {
                    return Err("a Vault entry must belong to an existing User".to_owned());
                }
                if self.vault_entry(data.entry).is_some() {
                    return Err("a Vault entry is recorded once".to_owned());
                }
                let request = match data.request {
                    Some(request) => {
                        let view = self
                            .vault_requests
                            .get(&request)
                            .ok_or("a Vault save must answer a recorded request")?;
                        if view.saved || view.declined {
                            return Err("a Vault request is answered once".to_owned());
                        }
                        if view.acting != data.owner {
                            return Err("a Vault save answers its own User's request".to_owned());
                        }
                        if view.kind != data.kind || view.name != data.name {
                            return Err(
                                "a Vault save keeps the entry its request asked for".to_owned()
                            );
                        }
                        let run = self
                            .runs
                            .get(&view.run)
                            .ok_or("a Vault request must belong to an existing run")?;
                        if run.acting != data.owner {
                            return Err("a Vault save names the request's User".to_owned());
                        }
                        Some(view.clone())
                    }
                    None => None,
                };
                match data.replaced {
                    Some(replaced) => {
                        let Some(request) = &request else {
                            return Err(
                                "a Vault replacement names the request it answers".to_owned()
                            );
                        };
                        if request.replace != Some(replaced) {
                            return Err(
                                "a Vault save replaces the entry its request named".to_owned()
                            );
                        }
                        let replaced = self
                            .vault_entry(replaced)
                            .ok_or("a replaced Vault entry must exist")?;
                        if replaced.owner != data.owner {
                            return Err(
                                "a replaced Vault entry belongs to the same User".to_owned()
                            );
                        }
                    }
                    None => {
                        if self.vault_entry_named(data.owner, &data.name).is_some() {
                            return Err(
                                "one User records one Vault entry under each name".to_owned()
                            );
                        }
                    }
                }
                // Every check ran before anything changed.
                if let Some(replaced) = data.replaced {
                    self.vault.retain(|entry| entry.entry != replaced);
                    // The replaced entry is gone, and its use goes with it: the
                    // replacement entry starts with no last use until a Bot
                    // uses it.
                    self.vault_last_uses.remove(&replaced);
                }
                self.vault.push(VaultView {
                    entry: data.entry,
                    owner: data.owner,
                    kind: data.kind,
                    name: data.name,
                    label: data.label,
                    hint: data.hint,
                    bots: data.bots,
                    sealed: data.sealed,
                    seq: event.seq,
                });
                if let Some(request) = request {
                    if let Some(view) = self.vault_requests.get_mut(&request.request) {
                        view.saved = true;
                    }
                    if let Some(run) = self.runs.get_mut(&request.run) {
                        run.status = RunStatus::Running;
                    }
                    self.follow_run(request.run);
                }
            }
            // The Bot reads the answer of its Vault tool call and continues.
            EventData::VaultAnswered(data) => {
                let (bot, acting) = self
                    .runs
                    .get(&data.run)
                    .map(|run| (run.bot, run.acting))
                    .ok_or("a Vault answer must belong to an existing run")?;
                if !matches!(event.author, Author::Bot(author) if author == bot) {
                    return Err("a Vault answer is written by the run's Bot".to_owned());
                }
                if event.acting != Some(acting) {
                    return Err("a Vault answer names the User the run acts for".to_owned());
                }
                // A call the record asked a card for is answered only after the
                // User saved the entry; every other Vault call answers at once.
                let waited = self.vault_requests.values().find(|view| {
                    view.run == data.run && view.step == data.step && view.call == data.call
                });
                if let Some(view) = waited {
                    if view.declined {
                        return Err("a declined Vault request takes no answer".to_owned());
                    }
                    if !view.saved {
                        return Err("a Vault answer belongs to a saved request".to_owned());
                    }
                }
                let request = waited.map(|view| view.request);
                if self
                    .vault_answers
                    .insert((data.run, data.step, data.call), data.answer)
                    .is_some()
                {
                    return Err("a Vault answer is recorded once".to_owned());
                }
                if let Some(request) = request {
                    if let Some(view) = self.vault_requests.get_mut(&request) {
                        view.answered = true;
                    }
                    if let Some(run) = self.runs.get_mut(&data.run)
                        && run.vault_request == Some(request)
                    {
                        run.vault_request = None;
                    }
                }
            }
            // The acting User's refusal ends the request; the Bot's own
            // `RunFinished` event decides what the run became.
            EventData::VaultDeclined(data) => {
                let view = self
                    .vault_requests
                    .get(&data.request)
                    .ok_or("a declined Vault request must exist")?;
                if view.saved || view.declined {
                    return Err("a Vault request is answered once".to_owned());
                }
                if view.run != data.run {
                    return Err("a declined Vault request names its run".to_owned());
                }
                if view.acting != data.user
                    || event.acting != Some(data.user)
                    || !matches!(event.author, Author::User(author) if author == data.user)
                {
                    return Err("a Vault request is answered by its acting User".to_owned());
                }
                if let Some(view) = self.vault_requests.get_mut(&data.request) {
                    view.declined = true;
                }
                if let Some(run) = self.runs.get_mut(&data.run)
                    && run.vault_request == Some(data.request)
                {
                    run.vault_request = None;
                }
            }
            // Only the entry's owner removes it, or the Bot acting for them.
            EventData::VaultRemoved(data) => {
                let owner = self
                    .vault_entry(data.entry)
                    .map(|entry| entry.owner)
                    .ok_or("a removed Vault entry must exist")?;
                let remover = match event.author {
                    Author::User(user) => event.acting.unwrap_or(user),
                    Author::Bot(_) => event
                        .acting
                        .ok_or("a Bot's Vault removal names the User it acts for")?,
                };
                if remover != owner {
                    return Err("only a Vault entry's owner removes it".to_owned());
                }
                self.vault.retain(|entry| entry.entry != data.entry);
                self.vault_last_uses.remove(&data.entry);
            }
            // A use is audit for the record; the (entry, Computer) pair is kept
            // so a later action can tell that this Computer already holds a
            // value its entry can no longer name.
            EventData::VaultUsed(data) => {
                if !self.bots.contains_key(&data.bot) {
                    return Err("a Vault use must name an existing Bot".to_owned());
                }
                if !self.computers.contains_key(&data.computer) {
                    return Err("a Vault use must name an existing Computer".to_owned());
                }
                self.vault_uses.insert((data.entry, data.computer));
                // A use admitted after the entry was removed between the
                // selection and the audit is still audit for the Computer's
                // exposure, but it must not give a non-existent entry a last
                // use. A later use of a live entry replaces an earlier one.
                if self.vault_entry(data.entry).is_some() {
                    self.vault_last_uses
                        .insert(data.entry, (event.at, data.bot));
                }
            }
            // An edit changes what the User reads and which Bots may use the
            // entry. Its name and kind identify it to tools, and a replacement
            // switches the entry to the sealed generation its event names; a
            // metadata edit names none and keeps the active one.
            EventData::VaultUpdated(data) => {
                let position = self
                    .vault
                    .iter()
                    .position(|entry| entry.entry == data.entry)
                    .ok_or("a Vault update names an existing entry")?;
                if !self.users.contains_key(&data.owner) {
                    return Err("a Vault update names an existing User".to_owned());
                }
                if self.vault[position].owner != data.owner {
                    return Err("a Vault update is its owner's".to_owned());
                }
                // The record's author rule admits any User, so the projection
                // decides that the edit is the owner's own.
                if !matches!(event.author, Author::User(author) if author == data.owner) {
                    return Err("a Vault update is authored by its owner".to_owned());
                }
                let entry = &mut self.vault[position];
                entry.label = data.label;
                entry.hint = data.hint;
                entry.bots = data.bots;
                if let Some(sealed) = data.sealed {
                    entry.sealed = Some(sealed);
                }
                // The last change's cursor is what a client reads to refresh
                // the entry it shows.
                entry.seq = event.seq;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::memory::MemoryKind;
    use neha::record::{
        ActionStatus, Author, BotAccess, ComputerSharing, Event, EventKind, KIND_VERSION, McpScope,
        McpTransport, PageAccess, RunWaitReason, TakeoverAnswer,
    };
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha::vault::{VaultBots, VaultKind};

    use super::{
        AFTER_CONTROL_NOTE, AccessView, ChatStatus, ChatView, FULL_ACCESS_CONSENT_VERSION,
        PlanProgress, RunStatus, State, TAKEOVER_DECLINED_NOTE,
    };
    use crate::store::Projection as _;

    fn event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64) -> Event {
        let acting = match author {
            Author::Bot(_) => Some(Id::new()),
            Author::User(_) => None,
        };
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

    fn acted_event(
        kind: EventKind,
        author: Author,
        acting: Id,
        data: serde_json::Value,
        seq: i64,
    ) -> Event {
        Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind,
            version: KIND_VERSION,
            at: Timestamp::from_microseconds(0).unwrap(),
            author,
            acting: Some(acting),
            command: Some(Id::new()),
            data,
        }
    }

    fn chat_created(chat: Id, owner: Id, bot: Id) -> serde_json::Value {
        serde_json::json!({"chat": chat, "owner": owner, "bot": bot})
    }

    fn a_user(state: &mut State, id: Id, seq: i64) {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": id.to_string(), "is_admin": false}),
                seq,
            ))
            .unwrap();
    }

    /// Adds a Computer and a Bot its owner may use, and returns the Bot.
    fn a_bot(state: &mut State, owner: Id, seq: i64) -> Id {
        let computer = Id::new();
        let bot = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                seq + 1,
            ))
            .unwrap();
        bot
    }

    #[test]
    fn a_chat_and_a_run_must_follow_their_bot_and_chat() {
        let owner = Id::new();
        let member = Id::new();
        let mut state = State::default();
        let bot = a_bot(&mut state, owner, 1);
        let chat = Id::new();

        // Another User's Chat needs the Bot shared with them.
        let refused = state.apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            serde_json::json!({"chat": chat, "owner": member, "bot": bot}),
            3,
        ));
        assert!(refused.is_err(), "an owner-only Bot allows no other Chat");

        // A Chat must name a Bot the record holds.
        let missing = state.apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": Id::new(), "owner": owner, "bot": Id::new()}),
            3,
        ));
        assert!(missing.is_err(), "a Chat names an existing Bot");

        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                3,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(member),
                serde_json::json!({"chat": chat, "owner": member, "bot": bot}),
                4,
            ))
            .unwrap();

        // A Run acts for the User whose Chat it works in.
        let refused = state.apply(&event(
            EventKind::RunQueued,
            Author::Bot(bot),
            serde_json::json!({
                "run": Id::new(),
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            5,
        ));
        assert!(refused.is_err(), "a Run acts for the Chat's User");
    }

    #[test]
    fn a_group_keeps_its_members_and_bot_access_invariant() {
        let owner = Id::new();
        let member = Id::new();
        let outsider = Id::new();
        let mut state = State::default();
        a_user(&mut state, owner, 1);
        a_user(&mut state, member, 2);
        a_user(&mut state, outsider, 3);
        let bot = a_bot(&mut state, owner, 4);
        let group = Id::new();
        state
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                7,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "member": {"kind": "user", "id": member},
                    "added_by": owner,
                }),
                8,
            ))
            .unwrap();
        assert!(state.reads_group(group, member).is_some());
        assert!(state.reads_group(group, outsider).is_none());
        let refused = state.apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            9,
        ));
        assert!(
            refused.is_err(),
            "a private Bot cannot join a Group with another User"
        );
        state
            .apply(&event(
                EventKind::GroupMemberRemoved,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "member": {"kind": "user", "id": member},
                    "removed_by": owner,
                }),
                10,
            ))
            .unwrap();
        assert!(state.reads_group(group, member).is_none());
    }

    fn file_added(file: Id, chat: Id) -> serde_json::Value {
        serde_json::json!({
            "file": file,
            "chat": chat,
            "name": "report.csv",
            "media_type": "text/csv",
            "size": 7,
            "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        })
    }

    fn message_added(chat: Id, text: &str, file: Option<Id>) -> serde_json::Value {
        serde_json::json!({"message": Id::new(), "chat": chat, "text": text, "file": file})
    }

    #[test]
    fn an_older_rule_shape_projects_and_grants_no_script_authority() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut state = State::default();
        let created = |kind, data, seq| event(kind, Author::User(owner), data, seq);
        state
            .apply(&created(
                EventKind::ComputerCreated,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&created(
                EventKind::BotCreated,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&created(
                EventKind::ChatCreated,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ))
            .unwrap();

        // A record written before skill rules named a script may hold a rule
        // for the whole tool. It must still project, and it must match no
        // script call: an upgrade never makes a Space unreadable.
        let legacy = Id::new();
        state
            .apply(&acted_event(
                EventKind::RuleAdded,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "rule": legacy,
                    "bot": bot,
                    "user": owner,
                    "effect": "allow",
                    "tool": "run_skill_script",
                    "command_prefix": null,
                    "path_prefix": null,
                }),
                4,
            ))
            .unwrap();
        assert_eq!(state.rules.len(), 1);
        assert!(state.rules[0].skill.is_none());

        // A call the Model got wrong, and a call to a skill the Bot does not
        // have, are recorded as actions without failing the projection and
        // without counting as a run.
        let run = Id::new();
        let run_data = serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        });
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data.clone(),
                5,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data,
                6,
            ))
            .unwrap();
        let start = |action, arguments, seq| {
            acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "run_skill_script",
                    "arguments": arguments,
                }),
                seq,
            )
        };
        state
            .apply(&start(Id::new(), serde_json::json!({"surprise": true}), 7))
            .unwrap();
        state
            .apply(&start(
                Id::new(),
                serde_json::json!({"skill": "missing", "script": "s.sh"}),
                8,
            ))
            .unwrap();
        assert!(
            state.script_runs.is_empty(),
            "a call that never runs marks no first run"
        );
    }

    #[test]
    fn a_screen_consent_is_rebuilt_from_its_decision() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let approval = Id::new();
        let mut record = Vec::new();
        let mut state = State::default();
        apply_recorded(
            &mut state,
            &mut record,
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                4,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ),
        );
        let mut asked = approval_requested(chat, bot, computer, owner, run, approval);
        asked["reason"] = serde_json::json!("first_screen_use");
        asked["tool"] = serde_json::json!("screenshot");
        asked["lasting_scope"] = serde_json::json!("every action on this Bot's screen");
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                owner,
                asked,
                6,
            ),
        );
        let mut decided = approval_decided(run, approval, true, owner);
        decided["lasting"] = serde_json::json!(true);
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::ApprovalDecided,
                Author::User(owner),
                owner,
                decided,
                7,
            ),
        );
        let screen_rule = Id::new();
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RuleAdded,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "rule": screen_rule,
                    "bot": bot,
                    "user": owner,
                    "effect": "allow",
                    "tool": "screenshot",
                    "screen": true,
                }),
                8,
            ),
        );
        let plain_rule = Id::new();
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RuleAdded,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "rule": plain_rule,
                    "bot": bot,
                    "user": owner,
                    "effect": "allow",
                    "tool": "screenshot",
                }),
                9,
            ),
        );

        assert!(
            state.screen_run_allowed(run),
            "the answer to the first screen use covers its run"
        );
        let tagged = state
            .rules
            .iter()
            .find(|rule| rule.rule == screen_rule)
            .unwrap();
        assert!(tagged.screen, "the consent's rule is tagged");
        let plain = state
            .rules
            .iter()
            .find(|rule| rule.rule == plain_rule)
            .unwrap();
        assert!(
            !plain.screen,
            "a rule that merely shares the tool name is no screen rule"
        );

        // A restart replays the same events into the same decisions.
        let mut rebuilt = State::default();
        for event in &record {
            rebuilt.apply(event).unwrap();
        }
        assert!(rebuilt.screen_run_allowed(run));
        assert_eq!(
            rebuilt
                .rules
                .iter()
                .map(|rule| (rule.rule, rule.screen))
                .collect::<Vec<_>>(),
            state
                .rules
                .iter()
                .map(|rule| (rule.rule, rule.screen))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_approval_must_name_its_runs_bot_and_chat() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let mut state = State::default();
        let created = |kind, data, seq| event(kind, Author::User(owner), data, seq);
        state
            .apply(&created(
                EventKind::ComputerCreated,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&created(
                EventKind::BotCreated,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&created(
                EventKind::ChatCreated,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ))
            .unwrap();
        let bot_author = Author::Bot(bot);
        let run_data = serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        });
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                bot_author,
                owner,
                run_data.clone(),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                bot_author,
                owner,
                run_data,
                5,
            ))
            .unwrap();
        let approval = Id::new();
        let action = Id::new();
        let requested = |named_bot: Id, named_chat: Id| {
            serde_json::json!({
                "approval": approval,
                "run": run,
                "bot": named_bot,
                "computer": computer,
                "chat": named_chat,
                "acting": owner,
                "action": action,
                "index": 0,
                "step": 1,
                "call": "call-1",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "shell: true",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "cautions": ["not_undoable"],
            })
        };
        assert!(
            state
                .apply(&event(
                    EventKind::ApprovalRequested,
                    bot_author,
                    requested(Id::new(), chat),
                    6,
                ))
                .is_err(),
            "an approval for another Bot is refused"
        );
        assert!(
            state
                .apply(&event(
                    EventKind::ApprovalRequested,
                    bot_author,
                    requested(bot, Id::new()),
                    6,
                ))
                .is_err(),
            "an approval for another Chat is refused"
        );
        state
            .apply(&event(
                EventKind::ApprovalRequested,
                bot_author,
                requested(bot, chat),
                6,
            ))
            .unwrap();

        // The acting User answers; nobody else.
        let decided = serde_json::json!({
            "approval": approval,
            "run": run,
            "allow": true,
            "lasting": false,
            "user": Id::new(),
        });
        let other = Id::new();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::ApprovalDecided,
                    Author::User(other),
                    other,
                    decided,
                    7,
                ))
                .is_err(),
            "only the acting User decides"
        );
        assert!(
            state
                .apply(&acted_event(
                    EventKind::RuleAdded,
                    Author::User(owner),
                    owner,
                    serde_json::json!({
                        "rule": Id::new(),
                        "bot": Id::new(),
                        "user": owner,
                        "effect": "ask",
                        "tool": "shell",
                    }),
                    8,
                ))
                .is_err(),
            "a rule needs an existing Bot"
        );

        // An ambiguous approval is a guard, not a rule hit.
        let mut confused = requested(bot, chat);
        confused["approval"] = serde_json::json!(Id::new());
        confused["ambiguous"] = serde_json::json!(true);
        confused["rule"] = serde_json::json!(Id::new());
        assert!(
            state
                .apply(&event(
                    EventKind::ApprovalRequested,
                    bot_author,
                    confused,
                    9,
                ))
                .is_err(),
            "an ambiguous approval names no rule"
        );

        // First use never carries the ambiguity flag.
        let mut first_use = requested(bot, chat);
        first_use["approval"] = serde_json::json!(Id::new());
        first_use["reason"] = serde_json::json!("first_use_local");
        first_use["ambiguous"] = serde_json::json!(true);
        assert!(
            state
                .apply(&event(
                    EventKind::ApprovalRequested,
                    bot_author,
                    first_use,
                    10,
                ))
                .is_err(),
            "a first use is not an ambiguous rule ask"
        );
    }

    #[test]
    fn an_approval_carries_the_directory_its_run_works_in() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut state = State::default();
        let created = |kind, data, seq| event(kind, Author::User(owner), data, seq);
        state
            .apply(&created(
                EventKind::ComputerCreated,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&created(
                EventKind::BotCreated,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&created(
                EventKind::ChatCreated,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ))
            .unwrap();

        let bot_author = Author::Bot(bot);
        // Queues one run, records the directory it works in when the run named
        // one, starts it, and asks for an approval inside it.
        let ask = |state: &mut State, run: Id, working_dir: Option<&str>, seq: i64| {
            let run_data = serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            });
            state
                .apply(&acted_event(
                    EventKind::RunQueued,
                    bot_author,
                    owner,
                    run_data.clone(),
                    seq,
                ))
                .unwrap();
            if let Some(working_dir) = working_dir {
                state
                    .apply(&acted_event(
                        EventKind::RunContext,
                        bot_author,
                        owner,
                        serde_json::json!({
                            "run": run,
                            "working_dir": working_dir,
                            "writable": true,
                        }),
                        seq + 1,
                    ))
                    .unwrap();
            }
            state
                .apply(&acted_event(
                    EventKind::RunStarted,
                    bot_author,
                    owner,
                    run_data,
                    seq + 2,
                ))
                .unwrap();
            state
                .apply(&acted_event(
                    EventKind::ApprovalRequested,
                    bot_author,
                    owner,
                    serde_json::json!({
                        "approval": Id::new(),
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "call-1",
                        "tool": "shell",
                        "arguments": {"command": "true"},
                        "summary": "shell: true",
                        "reason": "rule",
                        "rule": null,
                        "lasting_scope": null,
                        "cautions": ["not_undoable"],
                    }),
                    seq + 3,
                ))
                .unwrap();
        };

        // A record from before runs named a directory has none to project.
        ask(&mut state, Id::new(), None, 4);
        assert_eq!(state.approvals[0].cwd, None);

        // The directory the run named is the one its card shows.
        ask(&mut state, Id::new(), Some("/work/logs"), 8);
        assert_eq!(
            state.approvals[1].cwd.as_deref(),
            Some("/work/logs"),
            "the card names where the run works"
        );
    }

    #[test]
    fn a_rule_can_be_removed_by_its_bots_owner() {
        let owner = Id::new();
        let maker = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let rule = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ))
            .unwrap();
        // Another User made the rule; the Bot's owner removes it. The removal
        // names the remover, so it need not equal the maker.
        state
            .apply(&acted_event(
                EventKind::RuleAdded,
                Author::User(maker),
                maker,
                serde_json::json!({
                    "rule": rule,
                    "bot": bot,
                    "user": maker,
                    "effect": "ask",
                    "tool": "shell",
                }),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RuleRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"rule": rule, "bot": bot, "user": owner}),
                5,
            ))
            .unwrap();
        assert!(state.rules.iter().all(|view| view.rule != rule));
    }

    #[test]
    fn a_file_belongs_to_an_existing_chat() {
        let owner = Id::new();
        let user = Author::User(owner);
        let (chat, file) = (Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, Id::new(), chat, Id::new());
        state
            .apply(&event(
                EventKind::FileAdded,
                user,
                file_added(file, chat),
                4,
            ))
            .unwrap();

        let files = state.files_of(chat, None);
        assert_eq!(files.len(), 1);
        assert_eq!(
            (files[0].id, files[0].author, files[0].acting),
            (file, user, None)
        );
        assert_eq!(state.file_of(chat, file).unwrap().name, "report.csv");
        assert_eq!(state.owned_file(file, owner).unwrap().id, file);
        assert!(state.owned_file(file, Id::new()).is_none());

        let orphan = event(
            EventKind::FileAdded,
            user,
            file_added(Id::new(), Id::new()),
            5,
        );
        assert!(state.apply(&orphan).is_err());
        assert_eq!(state.files_of(chat, None).len(), 1);
    }

    #[test]
    fn a_message_file_belongs_to_the_message_chat() {
        let owner = Id::new();
        let user = Author::User(owner);
        let (first, second) = (Id::new(), Id::new());
        let file = Id::new();
        let mut state = State::default();
        let first_bot = a_bot(&mut state, owner, 10);
        let second_bot = a_bot(&mut state, owner, 20);
        for (seq, chat, bot) in [(1, first, first_bot), (2, second, second_bot)] {
            state
                .apply(&event(
                    EventKind::ChatCreated,
                    user,
                    chat_created(chat, owner, bot),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&event(
                EventKind::FileAdded,
                user,
                file_added(file, first),
                3,
            ))
            .unwrap();

        let carried = |chat, file| {
            event(
                EventKind::MessageAdded,
                user,
                message_added(chat, "", Some(file)),
                4,
            )
        };
        assert!(state.apply(&carried(second, file)).is_err());
        assert!(state.apply(&carried(first, Id::new())).is_err());
        state.apply(&carried(first, file)).unwrap();

        assert_eq!(state.messages_of(first, None)[0].file, Some(file));
    }

    #[test]
    fn a_card_file_belongs_to_the_message_chat() {
        let owner = Id::new();
        let user = Author::User(owner);
        let (first, second) = (Id::new(), Id::new());
        let file = Id::new();
        let mut state = State::default();
        let first_bot = a_bot(&mut state, owner, 10);
        let second_bot = a_bot(&mut state, owner, 20);
        for (seq, chat, bot) in [(1, first, first_bot), (2, second, second_bot)] {
            state
                .apply(&event(
                    EventKind::ChatCreated,
                    user,
                    chat_created(chat, owner, bot),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&event(
                EventKind::FileAdded,
                user,
                file_added(file, first),
                3,
            ))
            .unwrap();
        let carded = |seq, chat, card: serde_json::Value| {
            event(
                EventKind::MessageAdded,
                user,
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": "",
                    "card": card,
                }),
                seq,
            )
        };
        let app = |file: Id| serde_json::json!({"kind": "app", "file": file});

        // The File a Card shows belongs to the Chat the Message is in.
        assert!(state.apply(&carded(4, second, app(file))).is_err());
        assert!(state.apply(&carded(4, first, app(Id::new()))).is_err());
        // A kind this build does not know replays with its fields as they
        // were: the projection renders nothing for it, and a client shows a
        // placeholder.
        let future = serde_json::json!({
            "kind": "future",
            "file": file,
            "input": {"query": "hi"},
            "result": [1, 2],
            "csp": "default-src 'none'",
        });
        state.apply(&carded(4, first, future)).unwrap();
        state.apply(&carded(5, first, app(file))).unwrap();

        let messages = state.messages_of(first, None);
        assert_eq!(messages.len(), 2);
        let future = messages[0].card.as_ref().unwrap();
        assert_eq!(future.kind, "future");
        assert_eq!(future.file, Some(file));
        assert_eq!(future.input, Some(serde_json::json!({"query": "hi"})));
        assert_eq!(future.result, Some(serde_json::json!([1, 2])));
        assert_eq!(future.csp.as_deref(), Some("default-src 'none'"));
        assert_eq!(messages[1].card.as_ref().unwrap().kind, "app");
        assert_eq!(messages[1].card.as_ref().unwrap().file, Some(file));
    }

    #[test]
    fn a_file_message_names_the_file_for_the_model() {
        let owner = Id::new();
        let user = Author::User(owner);
        let (chat, file, other) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        let bot = a_bot(&mut state, owner, 10);
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                chat_created(chat, owner, bot),
                1,
            ))
            .unwrap();
        for (seq, file) in [(2, file), (3, other)] {
            state
                .apply(&event(
                    EventKind::FileAdded,
                    user,
                    file_added(file, chat),
                    seq,
                ))
                .unwrap();
        }
        for (seq, (text, file)) in [
            (4, ("see attached", Some(file))),
            (5, ("", Some(other))),
            (6, ("plain", None)),
        ] {
            state
                .apply(&event(
                    EventKind::MessageAdded,
                    user,
                    message_added(chat, text, file),
                    seq,
                ))
                .unwrap();
        }

        let named = format!("[File id={file} name=\"report.csv\" type=text/csv size=7]");
        assert_eq!(
            state.history(chat),
            vec![
                (user, format!("see attached\n\n{named}")),
                (
                    user,
                    format!("[File id={other} name=\"report.csv\" type=text/csv size=7]")
                ),
                (user, "plain".to_owned()),
            ]
        );
    }

    #[test]
    fn a_card_only_message_is_no_model_turn() {
        let owner = Id::new();
        let user = Author::User(owner);
        let chat = Id::new();
        let mut state = State::default();
        let bot_id = a_bot(&mut state, owner, 10);
        let bot = Author::Bot(bot_id);
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                chat_created(chat, owner, bot_id),
                1,
            ))
            .unwrap();
        let carded = |seq, text: &str| {
            event(
                EventKind::MessageAdded,
                bot,
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": text,
                    "card": {"kind": "future"},
                }),
                seq,
            )
        };
        // The Bot's Card Message is presentation: it would be an empty turn.
        state.apply(&carded(2, "")).unwrap();
        // A Message with text beside its Card is a turn like any other.
        state.apply(&carded(3, "here it is")).unwrap();

        assert_eq!(
            state.history(chat),
            vec![(bot, "here it is".to_owned())],
            "a Card-only Message is no turn the Model reads"
        );
        assert_eq!(
            state.history_between(chat, Seq::ZERO, Seq::from_i64(2).unwrap()),
            Vec::new(),
            "a resumed run's history leaves the Card-only Message out too"
        );
    }

    #[test]
    fn a_started_action_is_unknown_until_it_finishes() {
        let bot = Author::Bot(Id::new());
        let run = Id::new();
        let action = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::RunStarted,
                bot,
                serde_json::json!({
                    "run": run,
                    "chat": Id::new(),
                    "bot": Id::new(),
                    "command": Id::new(),
                    "message": Id::new(),
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::RunStep,
                bot,
                serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
                2,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ActionStarted,
                bot,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "shell",
                    "arguments": {"command": "true"},
                }),
                3,
            ))
            .unwrap();

        let view = state.runs.get(&run).unwrap();
        assert_eq!(view.steps.len(), 1);
        assert_eq!(view.actions.len(), 1);
        assert_eq!(view.actions[0].status, ActionStatus::Unknown);

        state
            .apply(&event(
                EventKind::ActionFinished,
                bot,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "shell",
                    "status": "succeeded",
                    "output": "ok",
                }),
                4,
            ))
            .unwrap();

        let view = state.runs.get(&run).unwrap();
        assert_eq!(view.actions[0].status, ActionStatus::Succeeded);
        assert_eq!(view.actions[0].output, "ok");
    }

    fn compaction(chat: Id, bot: Id, up_to_seq: i64, summary: &str) -> serde_json::Value {
        serde_json::json!({
            "chat": chat,
            "bot": bot,
            "up_to_seq": Seq::from_i64(up_to_seq).unwrap(),
            "summary": summary,
        })
    }

    #[test]
    fn a_compaction_marks_the_message_its_span_ends_at() {
        let owner = Id::new();
        let bot = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        for (seq, (author, text)) in [
            (4, (Author::User(owner), "first")),
            (5, (Author::Bot(bot), "second")),
            (6, (Author::User(owner), "third")),
        ] {
            state
                .apply(&acted_event(
                    EventKind::MessageAdded,
                    author,
                    owner,
                    message_added(chat, text, None),
                    seq,
                ))
                .unwrap();
        }
        assert!(state.compaction(chat).is_none());
        state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                owner,
                compaction(chat, bot, 5, "the first two"),
                7,
            ))
            .unwrap();

        let messages = state.messages_of(chat, None);
        assert_eq!(messages.len(), 3, "the record keeps every Message");
        assert_eq!(
            messages
                .iter()
                .map(|message| message.compacted)
                .collect::<Vec<_>>(),
            [Some(false), Some(true), Some(false)],
            "the boundary Message is the one the summary ends at"
        );
        assert_eq!(
            messages
                .iter()
                .map(|message| message.compacted_summary.as_deref())
                .collect::<Vec<_>>(),
            [None, Some("the first two"), None],
            "only the boundary Message carries the summary"
        );
        assert_eq!(
            state.compaction(chat).unwrap().up_to_seq,
            Seq::from_i64(5).unwrap()
        );

        // A later compaction advances the boundary; the earlier one stays in
        // the record but no longer marks a Message.
        state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                owner,
                compaction(chat, bot, 6, "the first three"),
                8,
            ))
            .unwrap();
        assert_eq!(
            state.compaction(chat).unwrap().up_to_seq,
            Seq::from_i64(6).unwrap()
        );
        assert_eq!(
            state
                .messages_of(chat, None)
                .iter()
                .map(|message| message.compacted)
                .collect::<Vec<_>>(),
            [Some(false), Some(false), Some(true)]
        );
        assert_eq!(
            state
                .messages_of(chat, None)
                .iter()
                .map(|message| message.compacted_summary.as_deref())
                .collect::<Vec<_>>(),
            [None, None, Some("the first three")],
            "a later boundary moves the summary with it"
        );

        // A replay of the same events projects the same state.
        let mut replayed = State::default();
        bot_chat(&mut replayed, owner, bot, chat, computer);
        for (seq, (author, text)) in [
            (4, (Author::User(owner), "first")),
            (5, (Author::Bot(bot), "second")),
            (6, (Author::User(owner), "third")),
        ] {
            replayed
                .apply(&acted_event(
                    EventKind::MessageAdded,
                    author,
                    owner,
                    message_added(chat, text, None),
                    seq,
                ))
                .unwrap();
        }
        for (seq, up_to_seq, summary) in [(7, 5, "the first two"), (8, 6, "the first three")] {
            replayed
                .apply(&acted_event(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    owner,
                    compaction(chat, bot, up_to_seq, summary),
                    seq,
                ))
                .unwrap();
        }
        assert_eq!(
            replayed
                .messages_of(chat, None)
                .iter()
                .map(|message| (message.seq, message.compacted))
                .collect::<Vec<_>>(),
            state
                .messages_of(chat, None)
                .iter()
                .map(|message| (message.seq, message.compacted))
                .collect::<Vec<_>>()
        );
        assert_eq!(replayed.compaction(chat), state.compaction(chat));
    }

    #[test]
    fn a_compaction_must_advance_the_chat_boundary() {
        let owner = Id::new();
        let bot = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        for (seq, text) in [(4, "first"), (5, "second")] {
            state
                .apply(&acted_event(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    owner,
                    message_added(chat, text, None),
                    seq,
                ))
                .unwrap();
        }
        let applied = |state: &mut State, data: serde_json::Value| {
            state
                .apply(&acted_event(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    owner,
                    data,
                    6,
                ))
                .is_ok()
        };

        // The Chat must exist, name its own Bot, and end at one of its
        // Messages.
        assert!(!applied(&mut state, compaction(chat, Id::new(), 5, "x")));
        assert!(!applied(&mut state, compaction(chat, bot, 99, "x")));
        assert!(!applied(&mut state, compaction(Id::new(), bot, 5, "x")));
        // The Bot's own author and the Chat's owner acting for it are what
        // make a compaction: a User, or another acting User, writes none.
        assert!(
            !state
                .apply(&acted_event(
                    EventKind::ChatCompacted,
                    Author::User(owner),
                    owner,
                    compaction(chat, bot, 5, "x"),
                    6,
                ))
                .is_ok()
        );
        assert!(
            !state
                .apply(&acted_event(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    Id::new(),
                    compaction(chat, bot, 5, "x"),
                    6,
                ))
                .is_ok()
        );
        assert!(applied(&mut state, compaction(chat, bot, 5, "x")));
        // A boundary only moves forward.
        assert!(!applied(&mut state, compaction(chat, bot, 5, "again")));
        assert!(!applied(&mut state, compaction(chat, bot, 4, "back")));
    }

    /// Builds a Bot and its Chat so a run has a place to be queued.
    fn bot_chat(state: &mut State, owner: Id, bot: Id, chat: Id, computer: Id) {
        let user = Author::User(owner);
        state
            .apply(&event(
                EventKind::ComputerCreated,
                user,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                user,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ))
            .unwrap();
    }

    #[test]
    fn a_page_projects_versions_and_its_own_access() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let computer = Id::new();
        let page = Id::new();
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let mut state = State::default();
        for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
            state
                .apply(&event(
                    EventKind::UserJoined,
                    Author::User(id),
                    serde_json::json!({"display_name": name, "is_admin": is_admin}),
                    seq,
                ))
                .unwrap();
        }
        bot_chat(&mut state, owner, bot, chat, computer);
        state
            .apply(&acted_event(
                EventKind::PageCreated,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "page": page,
                    "owner": owner,
                    "bot": bot,
                    "source_chat": chat,
                    "title": "Q3 report",
                }),
                10,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::PageSaved,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "page": page,
                    "version": 1,
                    "media_type": "text/html",
                    "size": 5,
                    "sha256": digest,
                }),
                11,
            ))
            .unwrap();

        let view = state.reads_page(page, owner).expect("the owner reads");
        assert_eq!(view.title, "Q3 report");
        assert_eq!(view.current_version, 1);
        assert_eq!(view.access, PageAccess::OwnerOnly);
        assert!(state.reads_page(page, member).is_none());

        state
            .apply(&event(
                EventKind::PageAccessChanged,
                Author::User(owner),
                serde_json::json!({
                    "page": page,
                    "previous": {"kind": "owner_only"},
                    "access": {"kind": "people", "users": [member]},
                }),
                12,
            ))
            .unwrap();
        assert!(state.reads_page(page, member).is_some());

        state
            .apply(&acted_event(
                EventKind::PageSaved,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "page": page,
                    "version": 2,
                    "media_type": "text/html",
                    "size": 6,
                    "sha256": digest,
                }),
                13,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::PageRenamed,
                Author::User(owner),
                serde_json::json!({"page": page, "title": "Q3 results"}),
                14,
            ))
            .unwrap();
        let view = state.reads_page(page, member).expect("the member reads");
        assert_eq!(view.current_version, 2);
        assert_eq!(view.title, "Q3 results");

        state
            .apply(&event(
                EventKind::PageDeleted,
                Author::User(owner),
                serde_json::json!({
                    "page": page,
                    "access": {"kind": "people", "users": [member]},
                }),
                15,
            ))
            .unwrap();
        assert!(state.page(page).is_none());
    }

    /// The live state the projection shows for one Chat.
    fn chat_projection(state: &State, chat: Id) -> (ChatStatus, Option<Id>) {
        let view = state.chats.get(&chat).expect("a known Chat");

        (view.status, view.active_run)
    }

    /// Applies a run event one Bot records.
    fn apply_run(
        state: &mut State,
        kind: EventKind,
        bot: Id,
        acting: Id,
        data: serde_json::Value,
        seq: i64,
    ) {
        state
            .apply(&acted_event(kind, Author::Bot(bot), acting, data, seq))
            .unwrap();
    }

    /// Applies the answer its acting User gives an approval.
    fn apply_decision(state: &mut State, owner: Id, data: serde_json::Value, seq: i64) {
        state
            .apply(&acted_event(
                EventKind::ApprovalDecided,
                Author::User(owner),
                owner,
                data,
                seq,
            ))
            .unwrap();
    }

    /// The data a run names itself with when it is queued or started.
    fn run_data(chat: Id, bot: Id, run: Id) -> serde_json::Value {
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        })
    }

    /// The data of an approval one run asks for.
    fn approval_requested(
        chat: Id,
        bot: Id,
        computer: Id,
        acting: Id,
        run: Id,
        approval: Id,
    ) -> serde_json::Value {
        serde_json::json!({
            "approval": approval,
            "run": run,
            "bot": bot,
            "computer": computer,
            "chat": chat,
            "acting": acting,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "shell",
            "arguments": {"command": "true"},
            "summary": "shell: true",
            "reason": "rule",
            "rule": null,
            "lasting_scope": null,
            "cautions": ["not_undoable"],
        })
    }

    /// The data of an answer to an approval.
    fn approval_decided(run: Id, approval: Id, allow: bool, user: Id) -> serde_json::Value {
        serde_json::json!({
            "approval": approval,
            "run": run,
            "allow": allow,
            "lasting": false,
            "user": user,
        })
    }

    /// The data of a run's end.
    fn run_finished(run: Id, status: &str) -> serde_json::Value {
        serde_json::json!({"run": run, "status": status})
    }

    /// Applies one event and keeps it, so a test can replay the record later.
    fn apply_recorded(state: &mut State, record: &mut Vec<Event>, event: Event) {
        state.apply(&event).unwrap();
        record.push(event);
    }

    #[test]
    fn a_space_setting_takes_an_admins_word() {
        let owner = Id::new();
        let member = Id::new();
        let mut state = State::default();
        for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
            state
                .apply(&event(
                    EventKind::UserJoined,
                    Author::User(id),
                    serde_json::json!({"display_name": name, "is_admin": is_admin}),
                    seq,
                ))
                .unwrap();
        }

        // A record that never wrote the setting reads as on.
        assert!(state.welcome_bot());
        state
            .apply(&event(
                EventKind::SpaceUpdated,
                Author::User(owner),
                serde_json::json!({"welcome_bot": false}),
                2,
            ))
            .unwrap();
        assert!(!state.welcome_bot());

        // A Member's event cannot change it, and the projection keeps the
        // value the Admin's event wrote.
        assert!(
            state
                .apply(&event(
                    EventKind::SpaceUpdated,
                    Author::User(member),
                    serde_json::json!({"welcome_bot": true}),
                    3,
                ))
                .is_err()
        );
        assert!(!state.welcome_bot());
    }

    #[test]
    fn desktop_quotas_are_a_space_setting() {
        let owner = Id::new();
        let member = Id::new();
        let mut state = State::default();
        for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
            state
                .apply(&event(
                    EventKind::UserJoined,
                    Author::User(id),
                    serde_json::json!({"display_name": name, "is_admin": is_admin}),
                    seq,
                ))
                .unwrap();
        }

        // A record that never wrote the quotas reads the deployment defaults.
        assert_eq!(state.desktop_limits((3, 10)), (3, 10));
        state
            .apply(&event(
                EventKind::SpaceQuotasUpdated,
                Author::User(owner),
                serde_json::json!({"desktops_per_user": 1, "desktops_per_space": 2}),
                2,
            ))
            .unwrap();
        assert_eq!(state.desktop_limits((3, 10)), (1, 2));

        // A Member's event cannot change them, and the projection keeps the
        // values the Admin's event wrote.
        assert!(
            state
                .apply(&event(
                    EventKind::SpaceQuotasUpdated,
                    Author::User(member),
                    serde_json::json!({"desktops_per_user": 2, "desktops_per_space": 4}),
                    3,
                ))
                .is_err()
        );
        assert_eq!(state.desktop_limits((3, 10)), (1, 2));
    }

    #[test]
    fn a_queued_run_waits_its_turn() {
        let owner = Id::new();
        let bot_id = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let (first, second) = (Id::new(), Id::new());
        let command = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                0,
            ))
            .unwrap();
        bot_chat(&mut state, owner, bot_id, chat, computer);
        let bot = Author::Bot(bot_id);
        for (seq, run) in [(4, first), (5, second)] {
            state
                .apply(&acted_event(
                    EventKind::RunQueued,
                    bot,
                    owner,
                    serde_json::json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot_id,
                        "command": command,
                        "message": Id::new(),
                    }),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&event(
                EventKind::RunStarted,
                bot,
                serde_json::json!({
                    "run": first,
                    "chat": chat,
                    "bot": bot_id,
                    "command": command,
                    "message": Id::new(),
                }),
                6,
            ))
            .unwrap();

        let first = &state.runs[&first];
        assert_eq!(first.status, RunStatus::Running);
        assert_eq!(first.seq, Seq::from_i64(4).unwrap());
        let active = state.active_runs(bot_id);
        assert_eq!(
            active.iter().map(|run| run.seq).collect::<Vec<_>>(),
            [Seq::from_i64(4).unwrap(), Seq::from_i64(5).unwrap()]
        );
        assert_eq!(active[1].status, RunStatus::Queued);

        // A run queued for a Chat the record does not hold cannot be placed.
        let orphan = event(
            EventKind::RunQueued,
            bot,
            serde_json::json!({
                "run": Id::new(),
                "chat": Id::new(),
                "bot": bot_id,
                "command": command,
                "message": Id::new(),
            }),
            7,
        );
        assert!(state.apply(&orphan).is_err());
    }

    #[test]
    fn an_old_record_without_a_queued_event_still_replays() {
        // A record written before runs were queued holds only the start event;
        // the run it starts must still appear after a replay.
        let owner = Id::new();
        let bot_id = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let (run, command, message) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot_id, chat, computer);
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                message_added(chat, "hello", None),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::RunStarted,
                Author::Bot(bot_id),
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot_id,
                    "command": command,
                    "message": message,
                }),
                5,
            ))
            .unwrap();

        let view = state.runs.get(&run).unwrap();
        assert_eq!(view.status, RunStatus::Running);
        assert_eq!(view.seq, Seq::from_i64(5).unwrap());
        assert_eq!(state.active_runs(bot_id), vec![view]);
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(run)),
            "an old record's started run makes its Chat work"
        );

        state
            .apply(&event(
                EventKind::RunFinished,
                Author::Bot(bot_id),
                serde_json::json!({"run": run, "status": "failed"}),
                6,
            ))
            .unwrap();
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Failed, None),
            "an old record's failed run leaves its Chat failed"
        );
    }

    #[test]
    fn a_chat_projects_the_state_of_its_runs() {
        let owner = Id::new();
        let bot_id = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let (first, second, third) = (Id::new(), Id::new(), Id::new());
        let first_ask = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot_id, chat, computer);
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Idle, None),
            "a new Chat follows no run"
        );

        // Queueing makes the Chat work, and the oldest queued run is the one
        // it follows.
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot_id,
            owner,
            run_data(chat, bot_id, first),
            4,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(first))
        );
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot_id,
            owner,
            run_data(chat, bot_id, second),
            5,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(first)),
            "a second queued run waits behind the first"
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot_id,
            owner,
            run_data(chat, bot_id, first),
            6,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(first))
        );

        // An approval makes the Chat wait; allowing it resumes the work.
        apply_run(
            &mut state,
            EventKind::ApprovalRequested,
            bot_id,
            owner,
            approval_requested(chat, bot_id, computer, owner, first, first_ask),
            7,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Waiting, Some(first))
        );
        apply_decision(
            &mut state,
            owner,
            approval_decided(first, first_ask, true, owner),
            8,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(first))
        );

        // The next queued run is followed once the first ends.
        apply_run(
            &mut state,
            EventKind::RunFinished,
            bot_id,
            owner,
            run_finished(first, "succeeded"),
            9,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(second))
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot_id,
            owner,
            run_data(chat, bot_id, second),
            10,
        );
        apply_run(
            &mut state,
            EventKind::RunFinished,
            bot_id,
            owner,
            run_finished(second, "failed"),
            11,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Failed, None),
            "a failed latest run leaves the Chat failed"
        );

        // A new run clears the failure as soon as it queues.
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot_id,
            owner,
            run_data(chat, bot_id, third),
            12,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(third))
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot_id,
            owner,
            run_data(chat, bot_id, third),
            13,
        );
        apply_run(
            &mut state,
            EventKind::RunFinished,
            bot_id,
            owner,
            run_finished(third, "succeeded"),
            14,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Idle, None),
            "a succeeded latest run leaves the Chat idle"
        );
    }

    #[test]
    fn a_screen_handoff_generation_is_rebuilt_from_the_record() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        let mut events = Vec::new();
        let mut apply = |state: &mut State, event: Event| {
            state.apply(&event).unwrap();
            events.push(event);
        };
        // The Space's own events first, so the replay below rebuilds the same
        // Bot and Computer the generations name.
        apply(
            &mut state,
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({"message": Id::new(), "chat": chat, "text": "look"}),
                4,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                6,
            ),
        );
        assert_eq!(state.screen_generation(computer, bot), 0);
        assert!(
            !state.screen_observation_is_stale(run, computer, bot),
            "a run that never looked has no stale picture"
        );

        // A claim and a release are two control transitions of the same
        // screen.
        let control = |action: &str, seq: i64| {
            acted_event(
                EventKind::ScreenControl,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "session": "session-1",
                    "bot": bot,
                    "controller": owner,
                    "action": action,
                }),
                seq,
            )
        };
        apply(&mut state, control("claimed", 7));
        assert_eq!(state.screen_generation(computer, bot), 1);
        apply(&mut state, control("released", 8));
        assert_eq!(state.screen_generation(computer, bot), 2);

        // A successful built-in screenshot records the generation its picture
        // was taken at, and the reply after it binds the look the Model now
        // decides from.
        let reply = |decision: Option<u64>, seq: i64| {
            acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [],
                    "usage": null,
                    "decision": decision,
                }),
                seq,
            )
        };
        let started = |action: Id, tool: &str, decision: Option<u64>, seq: i64| {
            acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": tool,
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": decision,
                }),
                seq,
            )
        };
        let finished = |action: Id, tool: &str, image: Option<&str>, seq: i64| {
            acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": tool,
                    "server": null,
                    "status": "succeeded",
                    "output": "",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": image,
                }),
                seq,
            )
        };
        // The first decision saw no picture; its reply takes the first one.
        apply(&mut state, reply(None, 9));
        assert!(
            !state.screen_observation_is_stale(run, computer, bot),
            "a decision bound to no picture has no observation to be stale"
        );
        let first = Id::new();
        apply(&mut state, started(first, "screenshot", None, 10));
        apply(
            &mut state,
            finished(first, "screenshot", Some("digest"), 11),
        );
        // Only the next Model request binds the picture the screenshot took.
        apply(&mut state, reply(Some(2), 12));
        assert!(
            !state.screen_observation_is_stale(run, computer, bot),
            "the next decision binds the picture at the generation it was taken"
        );

        // A handoff after the picture makes it stale; another action's
        // picture never is a look at the screen.
        apply(&mut state, control("claimed", 13));
        assert!(state.screen_observation_is_stale(run, computer, bot));
        let read = Id::new();
        apply(&mut state, started(read, "read_file", Some(2), 14));
        apply(&mut state, finished(read, "read_file", Some("other"), 15));
        assert!(
            state.screen_observation_is_stale(run, computer, bot),
            "only the built-in screenshot observes the screen"
        );
        // A screenshot the same reply takes does not refresh the decision it
        // was made without: only a later Model request binds the new look.
        let second = Id::new();
        apply(&mut state, started(second, "screenshot", Some(2), 16));
        apply(
            &mut state,
            finished(second, "screenshot", Some("fresh"), 17),
        );
        assert!(
            state.screen_observation_is_stale(run, computer, bot),
            "the reply's own screenshot does not move the binding"
        );
        apply(&mut state, reply(Some(3), 18));
        assert!(
            !state.screen_observation_is_stale(run, computer, bot),
            "a later decision binds the fresh look"
        );

        // The release after that decision is the last change of control: the
        // picture the run held is stale, and the resume that ends the wait
        // moves no generation of its own. The Computer heard the release's
        // count with its control notice, so both judge an action by the same
        // number.
        apply(&mut state, control("released", 19));
        assert_eq!(state.screen_generation(computer, bot), 4);
        apply(
            &mut state,
            acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "reason": "control", "decision": 3}),
                20,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
                21,
            ),
        );
        assert_eq!(
            state.screen_generation(computer, bot),
            4,
            "a resume moves no generation: only control transitions do"
        );
        assert!(
            state.screen_observation_is_stale(run, computer, bot),
            "the release moved the generation past the old picture"
        );

        // The resumed run looks again, and a later decision binds that look.
        let third = Id::new();
        apply(&mut state, started(third, "screenshot", Some(3), 22));
        apply(
            &mut state,
            finished(third, "screenshot", Some("after resume"), 23),
        );
        apply(&mut state, reply(Some(4), 24));
        assert!(
            !state.screen_observation_is_stale(run, computer, bot),
            "the last change of control is behind the fresh picture"
        );

        // A move counts its control end against the screen the Bot left.
        let other = Id::new();
        apply(
            &mut state,
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": other,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/other",
                }),
                25,
            ),
        );
        let left = state.screen_generation(computer, bot);
        let arrived = state.screen_generation(other, bot);
        apply(
            &mut state,
            event(
                EventKind::BotMoved,
                Author::User(owner),
                serde_json::json!({"bot": bot, "from": computer, "to": other}),
                26,
            ),
        );
        apply(&mut state, control("moved", 27));
        assert_eq!(
            state.screen_generation(computer, bot),
            left + 1,
            "the end belongs to the screen the Bot left"
        );
        assert_eq!(
            state.screen_generation(other, bot),
            arrived,
            "the screen the Bot arrived on had no handoff"
        );

        // Replaying the same events derives the same generations at every
        // point.
        let mut replayed = State::default();
        for event in &events {
            replayed.apply(event).unwrap();
        }
        for pair in [(computer, bot), (other, bot)] {
            assert_eq!(
                replayed.screen_generation(pair.0, pair.1),
                state.screen_generation(pair.0, pair.1)
            );
        }
        assert!(replayed.screen_observation_is_stale(run, computer, bot));
    }

    #[test]
    fn a_refused_input_leaves_a_requirement_the_record_replays_and_a_picture_ends() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        let mut events = Vec::new();
        let mut apply = |state: &mut State, event: Event| {
            state.apply(&event).unwrap();
            events.push(event);
        };
        apply(
            &mut state,
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                4,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ),
        );
        // The run's first decision binds the generation the request began at.
        state.begin_decision(run, computer, bot);
        assert_eq!(state.run_decision(run), Some(0));
        assert!(!state.screen_input_is_stale(run, computer, bot));

        // Dispatch refuses an input whose screen moved past that decision and
        // records the requirement with the result.
        let click = Id::new();
        apply(
            &mut state,
            acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": click,
                    "tool": "left_click",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": 0,
                }),
                6,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": click,
                    "tool": "left_click",
                    "server": null,
                    "status": "failed",
                    "output": "the screen changed while this action was ready",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": null,
                    "observation_required": true,
                }),
                7,
            ),
        );
        assert!(
            state.observation_required(run),
            "the record says the run owes a fresh screenshot"
        );
        // Asking the Model again keeps the picture-less baseline and does not
        // end the requirement.
        state.begin_decision(run, computer, bot);
        assert_eq!(state.run_decision(run), Some(0));
        assert!(
            state.screen_input_is_stale(run, computer, bot),
            "a new decision without a picture is not a look at the screen"
        );

        // A failed screenshot clears nothing.
        let failed = Id::new();
        apply(
            &mut state,
            acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "action": failed,
                    "tool": "screenshot",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": 0,
                }),
                8,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "action": failed,
                    "tool": "screenshot",
                    "server": null,
                    "status": "failed",
                    "output": "no display",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": null,
                }),
                9,
            ),
        );
        state.begin_decision(run, computer, bot);
        assert!(
            state.observation_required(run),
            "a failed screenshot is no observation"
        );

        // A successful built-in screenshot recorded with its picture ends the
        // requirement when the next decision binds it.
        let picture = Id::new();
        apply(
            &mut state,
            acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "action": picture,
                    "tool": "screenshot",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": 0,
                }),
                10,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "action": picture,
                    "tool": "screenshot",
                    "server": null,
                    "status": "succeeded",
                    "output": "screenshot",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": "digest",
                    "observation_required": true,
                }),
                11,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "content": null,
                    "calls": [],
                    "usage": null,
                    "decision": 0,
                }),
                12,
            ),
        );
        assert!(
            !state.observation_required(run),
            "the decision bound the fresh picture"
        );
        assert!(!state.screen_input_is_stale(run, computer, bot));

        // A replay derives the same requirement at the same points.
        let mut replayed = State::default();
        for (index, event) in events.iter().enumerate() {
            replayed.apply(event).unwrap();
            if index == 6 {
                assert!(
                    replayed.observation_required(run),
                    "the refusal's result replays the requirement"
                );
            }
        }
        assert!(
            !replayed.observation_required(run),
            "the replay ends it at the decision that bound the picture"
        );
        assert!(!replayed.screen_input_is_stale(run, computer, bot));
    }

    #[test]
    fn a_screenshot_that_lands_after_a_handoff_keeps_the_look_it_took() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot,
            owner,
            run_data(chat, bot, run),
            4,
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot,
            owner,
            run_data(chat, bot, run),
            5,
        );
        let control = |action: &str, seq: i64| {
            acted_event(
                EventKind::ScreenControl,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "session": "session-1",
                    "bot": bot,
                    "controller": owner,
                    "action": action,
                }),
                seq,
            )
        };
        state.apply(&control("claimed", 6)).unwrap();
        state.apply(&control("released", 7)).unwrap();
        // The decision saw no picture; its screenshot starts at generation 2.
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [],
                    "usage": null,
                    "decision": null,
                }),
                8,
            ))
            .unwrap();
        let action = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "screenshot",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": null,
                }),
                9,
            ))
            .unwrap();
        // The result lands after another handoff, at generation 3.
        state.apply(&control("claimed", 10)).unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "screenshot",
                    "server": null,
                    "status": "succeeded",
                    "output": "",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": "digest",
                }),
                11,
            ))
            .unwrap();
        // The next request binds the look the run took (generation 2), not the
        // generation its result landed at (3): the picture is stale.
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "content": null,
                    "calls": [],
                    "usage": null,
                    "decision": 2,
                }),
                12,
            ))
            .unwrap();
        assert!(
            state.screen_observation_is_stale(run, computer, bot),
            "the delayed result keeps the generation the screenshot started at"
        );
    }

    #[test]
    fn a_decision_without_a_picture_binds_the_generation_it_started_at() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        let mut events = Vec::new();
        let mut apply = |state: &mut State, event: Event| {
            state.apply(&event).unwrap();
            events.push(event);
        };
        apply(
            &mut state,
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ),
        );
        apply(
            &mut state,
            event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({"message": Id::new(), "chat": chat, "text": "click it"}),
                4,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ),
        );
        apply(
            &mut state,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                6,
            ),
        );

        // The run's first Model decision begins with no picture and no
        // handoff yet: the generation it starts at is the one its reply is
        // judged against.
        state.begin_decision(run, computer, bot);
        assert_eq!(state.run_decision(run), Some(0));
        assert!(!state.screen_observation_is_stale(run, computer, bot));

        // The User takes the screen, changes it, and gives it back while the
        // Model prepares the reply: the reply was decided from a screen that
        // changed hands.
        for (action, seq) in [("claimed", 7), ("released", 8)] {
            apply(
                &mut state,
                acted_event(
                    EventKind::ScreenControl,
                    Author::User(owner),
                    owner,
                    serde_json::json!({
                        "session": "session-1",
                        "bot": bot,
                        "controller": owner,
                        "action": action,
                    }),
                    seq,
                ),
            );
        }
        assert_eq!(state.screen_generation(computer, bot), 2);
        assert!(
            state.screen_observation_is_stale(run, computer, bot),
            "a handoff during the request makes the decision stale"
        );

        // The reply records the binding it was decided at, so a restart that
        // replays the record judges the same reply against the same screen.
        apply(
            &mut state,
            acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [],
                    "usage": null,
                    "decision": 0,
                }),
                9,
            ),
        );
        let mut replayed = State::default();
        for event in &events {
            replayed.apply(event).unwrap();
        }
        assert_eq!(replayed.run_decision(run), Some(0));
        assert!(
            replayed.screen_observation_is_stale(run, computer, bot),
            "the replay reads the reply's binding and calls it stale"
        );

        // A run whose screen never changed hands keeps today's behavior: its
        // first reply may act on the screen it decided from.
        let quiet = Id::new();
        replayed.begin_decision(quiet, computer, bot);
        assert_eq!(
            replayed.run_decision(quiet),
            Some(2),
            "a decision made after the handoff binds the generation it starts at"
        );
        assert!(
            !replayed.screen_observation_is_stale(quiet, computer, bot),
            "no later handoff leaves the decision fresh"
        );
    }

    #[test]
    fn a_run_that_stands_aside_waits_and_resumes_from_the_record() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": "look at the screen",
                }),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                6,
            ))
            .unwrap();

        // The screen belongs to a User: the run stands aside with no action.
        state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "reason": "control"}),
                7,
            ))
            .unwrap();
        let view = &state.runs[&run];
        assert_eq!(view.status, RunStatus::Waiting);
        assert_eq!(
            view.waiting.as_ref().map(|wait| wait.reason),
            Some(neha::record::RunWaitReason::Control)
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Waiting, Some(run))
        );
        assert_eq!(
            state.chats[&chat].waiting.as_ref().map(|wait| wait.reason),
            Some(neha::record::RunWaitReason::Control),
            "the Chat view says why its run waits"
        );

        // Control was given back: the record ends the wait, and the run is
        // ready and carries the sentence its first request reads.
        state
            .apply(&acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
                8,
            ))
            .unwrap();
        assert_eq!(state.runs[&run].status, RunStatus::Running);
        assert!(state.runs[&run].waiting.is_none());
        assert!(state.is_recovering(&state.runs[&run]));
        assert!(state.is_handoff_resume(run));
        assert_eq!(
            state.take_resume_note(run),
            Some(AFTER_CONTROL_NOTE.to_owned())
        );
        assert_eq!(state.take_resume_note(run), None, "the note is read once");
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(run))
        );

        // A takeover request waits with its sentence and its identity, and a
        // decline ends the wait and leaves the run ready to continue.
        let request = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in to the bank, then tell me.",
                    "request": request,
                }),
                9,
            ))
            .unwrap();
        let view = &state.runs[&run];
        assert_eq!(view.status, RunStatus::Waiting);
        assert_eq!(
            view.waiting.as_ref().and_then(|wait| wait.text.as_deref()),
            Some("Sign in to the bank, then tell me.")
        );
        assert_eq!(
            view.waiting.as_ref().and_then(|wait| wait.request),
            Some(request)
        );
        // An answer to another request of the run changes nothing.
        let error = state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in to the bank, then tell me.",
                    "answer": "not_now",
                    "request": Id::new(),
                }),
                10,
            ))
            .unwrap_err();
        assert_eq!(error, "a decline answers the request it names");
        state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in to the bank, then tell me.",
                    "answer": "not_now",
                    "request": request,
                }),
                11,
            ))
            .unwrap();
        let view = &state.runs[&run];
        assert_eq!(view.status, RunStatus::Running);
        assert_eq!(
            view.waiting.as_ref().and_then(|wait| wait.answer),
            Some(neha::record::TakeoverAnswer::NotNow)
        );
        state
            .apply(&acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover_declined",
                    "instruction": TAKEOVER_DECLINED_NOTE,
                }),
                12,
            ))
            .unwrap();
        assert!(state.runs[&run].waiting.is_none());
        assert_eq!(
            state.take_resume_note(run),
            Some(TAKEOVER_DECLINED_NOTE.to_owned())
        );

        // A wait cannot be recorded twice, and only the run's acting User
        // answers one.
        let second = state.runs[&run].clone();
        assert!(second.waiting.is_none());
        let error = state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in.",
                    "answer": "not_now",
                    "request": request,
                }),
                13,
            ))
            .unwrap_err();
        assert_eq!(error, "a declined takeover answers a request");
    }

    #[test]
    fn a_waiting_chat_follows_its_oldest_approval() {
        let owner = Id::new();
        let bot_id = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let (first, second) = (Id::new(), Id::new());
        let (first_ask, second_ask) = (Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot_id, chat, computer);
        for (seq, run) in [(4, first), (5, second)] {
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot_id,
                owner,
                run_data(chat, bot_id, run),
                seq,
            );
        }

        // A waiting run does not hold the Bot's queue, so a later run starts
        // and asks for its own approval too.
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot_id,
            owner,
            run_data(chat, bot_id, first),
            6,
        );
        apply_run(
            &mut state,
            EventKind::ApprovalRequested,
            bot_id,
            owner,
            approval_requested(chat, bot_id, computer, owner, first, first_ask),
            7,
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot_id,
            owner,
            run_data(chat, bot_id, second),
            8,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Waiting, Some(first)),
            "a waiting run wins over a working one"
        );
        apply_run(
            &mut state,
            EventKind::ApprovalRequested,
            bot_id,
            owner,
            approval_requested(chat, bot_id, computer, owner, second, second_ask),
            9,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Waiting, Some(first)),
            "the oldest approval is the one the Chat waits on"
        );

        // Answering the first leaves the Chat waiting on the second.
        apply_decision(
            &mut state,
            owner,
            approval_decided(first, first_ask, true, owner),
            10,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Waiting, Some(second))
        );

        // Denying the second ends it, and the allowed first run works on.
        apply_decision(
            &mut state,
            owner,
            approval_decided(second, second_ask, false, owner),
            11,
        );
        apply_run(
            &mut state,
            EventKind::RunFinished,
            bot_id,
            owner,
            run_finished(second, "failed"),
            12,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Working, Some(first))
        );
    }

    #[test]
    fn a_denied_run_leaves_a_failed_chat() {
        let owner = Id::new();
        let bot_id = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let (run, approval) = (Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot_id, chat, computer);
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot_id,
            owner,
            run_data(chat, bot_id, run),
            4,
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot_id,
            owner,
            run_data(chat, bot_id, run),
            5,
        );
        apply_run(
            &mut state,
            EventKind::ApprovalRequested,
            bot_id,
            owner,
            approval_requested(chat, bot_id, computer, owner, run, approval),
            6,
        );
        assert_eq!(
            chat_projection(&state, chat),
            (ChatStatus::Waiting, Some(run))
        );

        // The answer and the run's failure are recorded together, so a reader
        // never sees a wait the User already answered.
        apply_decision(
            &mut state,
            owner,
            approval_decided(run, approval, false, owner),
            7,
        );
        apply_run(
            &mut state,
            EventKind::RunFinished,
            bot_id,
            owner,
            run_finished(run, "failed"),
            8,
        );
        assert_eq!(chat_projection(&state, chat), (ChatStatus::Failed, None));
    }

    #[test]
    fn a_chat_view_crosses_the_wire_with_its_state() {
        for (status, slug) in [
            (ChatStatus::Idle, "idle"),
            (ChatStatus::Working, "working"),
            (ChatStatus::Waiting, "waiting"),
            (ChatStatus::Failed, "failed"),
        ] {
            assert_eq!(
                serde_json::to_value(status).unwrap(),
                serde_json::json!(slug)
            );
        }

        // A client written before the state existed reads a Chat as idle, and
        // an unknown state is an error rather than an idle Chat.
        let id = Id::new();
        let old = serde_json::json!({"id": id, "owner": Id::new(), "bot": Id::new()});
        let view: ChatView = serde_json::from_value(old).unwrap();
        assert_eq!(view.status, ChatStatus::Idle);
        assert_eq!(view.active_run, None);
        assert!(serde_json::from_str::<ChatStatus>("\"done\"").is_err());

        // The state a client receives is explicit, next to the old fields.
        let run = Id::new();
        let view = ChatView {
            id,
            owner: Id::new(),
            bot: Id::new(),
            status: ChatStatus::Working,
            active_run: Some(run),
            plan: Some(PlanProgress { done: 2, total: 5 }),
            waiting: None,
        };
        let value = serde_json::to_value(&view).unwrap();
        assert_eq!(value["id"], serde_json::json!(id));
        assert_eq!(value["status"], "working");
        assert_eq!(value["active_run"], serde_json::json!(run));
        assert_eq!(value["plan"], serde_json::json!({"done": 2, "total": 5}));
        // An old answer with no plan reads as a run that holds none.
        let old = serde_json::json!({
            "id": id,
            "owner": Id::new(),
            "bot": Id::new(),
            "status": "working",
            "active_run": run,
        });
        assert_eq!(serde_json::from_value::<ChatView>(old).unwrap().plan, None);
    }

    #[test]
    fn a_later_failure_outlives_an_earlier_success() {
        // A waiting run does not hold the Bot's queue, so this order is
        // reachable: the first run waits for its approval, a later run starts
        // and succeeds, and only then is the first denied.
        let owner = Id::new();
        let bot_id = Id::new();
        let (computer, chat) = (Id::new(), Id::new());
        let (first, second, third) = (Id::new(), Id::new(), Id::new());
        let first_ask = Id::new();
        let mut live = State::default();
        bot_chat(&mut live, owner, bot_id, chat, computer);
        let mut record = Vec::new();

        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot_id),
                owner,
                run_data(chat, bot_id, first),
                4,
            ),
        );
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot_id),
                owner,
                run_data(chat, bot_id, first),
                5,
            ),
        );
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::ApprovalRequested,
                Author::Bot(bot_id),
                owner,
                approval_requested(chat, bot_id, computer, owner, first, first_ask),
                6,
            ),
        );
        assert_eq!(
            chat_projection(&live, chat),
            (ChatStatus::Waiting, Some(first))
        );

        // The newer run starts and succeeds while the first run waits.
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot_id),
                owner,
                run_data(chat, bot_id, second),
                7,
            ),
        );
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot_id),
                owner,
                run_data(chat, bot_id, second),
                8,
            ),
        );
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunFinished,
                Author::Bot(bot_id),
                owner,
                run_finished(second, "succeeded"),
                9,
            ),
        );
        assert_eq!(
            chat_projection(&live, chat),
            (ChatStatus::Waiting, Some(first)),
            "the wait outranks the newer run"
        );

        // The first run is denied and fails. Its end is the latest event that
        // ended a run, so the Chat stays failed even though the run with the
        // larger queue cursor succeeded.
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::ApprovalDecided,
                Author::User(owner),
                owner,
                approval_decided(first, first_ask, false, owner),
                10,
            ),
        );
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunFinished,
                Author::Bot(bot_id),
                owner,
                run_finished(first, "failed"),
                11,
            ),
        );
        assert_eq!(
            chat_projection(&live, chat),
            (ChatStatus::Failed, None),
            "the later failure keeps the Chat failed"
        );

        // A replay of the same record shows the same state.
        let mut replay = State::default();
        bot_chat(&mut replay, owner, bot_id, chat, computer);
        for event in &record {
            replay.apply(event).unwrap();
        }
        assert_eq!(chat_projection(&replay, chat), (ChatStatus::Failed, None));
        assert_eq!(replay.chats[&chat], live.chats[&chat]);

        // The next run clears the failure when it queues.
        apply_recorded(
            &mut live,
            &mut record,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot_id),
                owner,
                run_data(chat, bot_id, third),
                12,
            ),
        );
        assert_eq!(
            chat_projection(&live, chat),
            (ChatStatus::Working, Some(third))
        );
    }

    #[test]
    fn the_chat_projection_reads_its_index_not_the_record_history() {
        // A record long enough that a projection walking the runs would visit
        // tens of thousands of them: 128 Chats, each with 20 finished runs.
        const CHATS: usize = 128;
        const RUNS: usize = 20;

        let owner = Id::new();
        let user = Author::User(owner);
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::UserJoined,
                user,
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                0,
            ))
            .unwrap();
        let mut seq = 1_i64;
        let mut chats: Vec<(Id, (ChatStatus, Option<Id>))> = Vec::with_capacity(CHATS);
        for index in 0..CHATS {
            let computer = Id::new();
            let bot = Id::new();
            let chat = Id::new();
            state
                .apply(&event(
                    EventKind::ComputerCreated,
                    user,
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&event(
                    EventKind::BotCreated,
                    user,
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&event(
                    EventKind::ChatCreated,
                    user,
                    serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                    seq,
                ))
                .unwrap();
            seq += 1;

            // Every Chat finishes 20 runs; an even Chat fails its last one.
            let mut last_ended = "succeeded";
            for run_index in 0..RUNS {
                let run = Id::new();
                apply_run(
                    &mut state,
                    EventKind::RunQueued,
                    bot,
                    owner,
                    run_data(chat, bot, run),
                    seq,
                );
                seq += 1;
                apply_run(
                    &mut state,
                    EventKind::RunStarted,
                    bot,
                    owner,
                    run_data(chat, bot, run),
                    seq,
                );
                seq += 1;
                let ended = if index % 2 == 0 && run_index + 1 == RUNS {
                    "failed"
                } else {
                    "succeeded"
                };
                apply_run(
                    &mut state,
                    EventKind::RunFinished,
                    bot,
                    owner,
                    run_finished(run, ended),
                    seq,
                );
                last_ended = ended;
                seq += 1;
            }

            // Two Chats end with a live run, so the index keeps one waiting
            // and one working run.
            let mut active = None;
            if index == 0 {
                let run = Id::new();
                apply_run(
                    &mut state,
                    EventKind::RunQueued,
                    bot,
                    owner,
                    run_data(chat, bot, run),
                    seq,
                );
                seq += 1;
                apply_run(
                    &mut state,
                    EventKind::RunStarted,
                    bot,
                    owner,
                    run_data(chat, bot, run),
                    seq,
                );
                seq += 1;
                apply_run(
                    &mut state,
                    EventKind::ApprovalRequested,
                    bot,
                    owner,
                    approval_requested(chat, bot, computer, owner, run, Id::new()),
                    seq,
                );
                seq += 1;
                active = Some((ChatStatus::Waiting, Some(run)));
            } else if index == 1 {
                let run = Id::new();
                apply_run(
                    &mut state,
                    EventKind::RunQueued,
                    bot,
                    owner,
                    run_data(chat, bot, run),
                    seq,
                );
                seq += 1;
                active = Some((ChatStatus::Working, Some(run)));
            }
            let expected = active.unwrap_or_else(|| {
                if last_ended == "failed" {
                    (ChatStatus::Failed, None)
                } else {
                    (ChatStatus::Idle, None)
                }
            });
            chats.push((chat, expected));
        }

        // The projection keeps one index entry per Chat and only the live
        // runs, not one entry per run the record ever held.
        assert_eq!(state.chat_runs.len(), CHATS);
        let mut live = 0;
        for (index, (chat, expected)) in chats.iter().enumerate() {
            let view = &state.chats[chat];
            assert_eq!(
                (view.status, view.active_run),
                *expected,
                "Chat {index} projects its state"
            );
            let runs = state.chat_runs.get(chat).unwrap();
            live += runs.waiting.len() + runs.working.len();
            assert_eq!(
                runs.failed,
                matches!(expected.0, ChatStatus::Failed),
                "the failure flag follows the latest ended run of Chat {index}"
            );
        }
        assert_eq!(live, 2, "the index keeps only the live runs");

        // The state comes from the index. With the run history gone, the same
        // Chats project the same state; a projection that walked the runs
        // would fall back to idle here.
        let before: Vec<(ChatStatus, Option<Id>)> = chats
            .iter()
            .map(|(chat, _)| (state.chats[chat].status, state.chats[chat].active_run))
            .collect();
        state.runs.clear();
        for (chat, _) in &chats {
            state.project_chat_view(*chat);
        }
        let after: Vec<(ChatStatus, Option<Id>)> = chats
            .iter()
            .map(|(chat, _)| (state.chats[chat].status, state.chats[chat].active_run))
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn a_move_changes_the_bots_computer() {
        let owner = Id::new();
        let (from, to, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, from);
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": to,
                    "owner": owner,
                    "kind": "real",
                    "workspace": "/home/ada/neha",
                }),
                4,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].computer, from);

        state
            .apply(&event(
                EventKind::BotMoved,
                Author::User(owner),
                serde_json::json!({"bot": bot, "from": from, "to": to}),
                5,
            ))
            .unwrap();

        assert_eq!(state.bots[&bot].computer, to);
        assert_eq!(state.bots[&bot].id, bot);
    }

    #[test]
    fn a_moved_bot_must_exist() {
        let owner = Id::new();
        let mut state = State::default();
        let error = state
            .apply(&event(
                EventKind::BotMoved,
                Author::User(owner),
                serde_json::json!({"bot": Id::new(), "from": Id::new(), "to": Id::new()}),
                1,
            ))
            .unwrap_err();

        assert_eq!(error, "a moved Bot must exist");
    }

    #[test]
    fn a_move_starts_from_the_bots_computer() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        let other = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": other,
                    "owner": owner,
                    "kind": "real",
                    "workspace": "/home/ada/neha",
                }),
                4,
            ))
            .unwrap();

        let error = state
            .apply(&event(
                EventKind::BotMoved,
                Author::User(owner),
                serde_json::json!({"bot": bot, "from": other, "to": other}),
                5,
            ))
            .unwrap_err();

        assert_eq!(error, "a move starts from the Bot's Computer");
        assert_eq!(state.bots[&bot].computer, computer);
    }

    #[test]
    fn a_move_goes_to_an_existing_computer() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        let missing = Id::new();

        let error = state
            .apply(&event(
                EventKind::BotMoved,
                Author::User(owner),
                serde_json::json!({"bot": bot, "from": computer, "to": missing}),
                4,
            ))
            .unwrap_err();

        assert_eq!(error, "a move goes to an existing Computer");
        assert_eq!(state.bots[&bot].computer, computer);
    }

    #[test]
    fn a_created_bot_keeps_its_chosen_picture() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                    "picture": {"shape": "sparkle", "colour": "violet", "value": 20},
                }),
                2,
            ))
            .unwrap();

        assert_eq!(
            state.bots[&bot].picture,
            Some(neha::surface::BotPicture {
                shape: neha::surface::BotPictureShape::Sparkle,
                colour: neha::surface::BotPictureColour::Violet,
                value: Some(20),
            })
        );
    }

    #[test]
    fn a_bot_rename_changes_only_its_name() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        assert_eq!(
            state.bots[&bot].name, "Scout",
            "the Bot keeps the name it was created with"
        );

        state
            .apply(&event(
                EventKind::BotRenamed,
                Author::User(owner),
                serde_json::json!({"bot": bot, "name": "Scout the Second"}),
                4,
            ))
            .unwrap();

        assert_eq!(state.bots[&bot].name, "Scout the Second");
        assert_eq!(state.bots[&bot].owner, owner);
        assert_eq!(state.bots[&bot].chat, chat);
    }

    #[test]
    fn a_bot_access_change_projects_and_only_its_owner_writes_it() {
        let (mut state, owner, bot, _chat) = bot_state(1);

        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                4,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].access, BotAccess::Everyone);

        let other = Id::new();
        let error = state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(other),
                serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
                5,
            ))
            .unwrap_err();
        assert_eq!(error, "only a Bot's owner changes its access");
    }

    #[test]
    fn a_chat_with_a_shared_bot_belongs_to_the_allowed_user_only() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let member = Id::new();
        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                4,
            ))
            .unwrap();
        let chat = Id::new();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(member),
                serde_json::json!({"chat": chat, "owner": member, "bot": bot}),
                5,
            ))
            .unwrap();
        assert_eq!(state.chats[&chat].owner, member);
        assert_eq!(state.chats[&chat].bot, bot);

        // One Chat for one User and Bot, however it is opened.
        let error = state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(member),
                serde_json::json!({"chat": Id::new(), "owner": member, "bot": bot}),
                6,
            ))
            .unwrap_err();
        assert_eq!(error, "a User has at most one Chat with a Bot");
    }

    #[test]
    fn a_renamed_bot_must_exist() {
        let mut state = State::default();
        let error = state
            .apply(&event(
                EventKind::BotRenamed,
                Author::User(Id::new()),
                serde_json::json!({"bot": Id::new(), "name": "Scout"}),
                1,
            ))
            .unwrap_err();

        assert_eq!(error, "a renamed Bot must exist");
    }

    #[test]
    fn a_bot_update_resets_the_choices_it_names() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let model = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        let user = Author::User(owner);
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({"bot": bot, "model": model, "thinking": "low"}),
                4,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].model, Some(model));
        assert_eq!(
            state.bots[&bot].thinking,
            Some(neha::surface::ThinkingLevel::Low)
        );

        // An old update without the reset fields never clears a choice.
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({"bot": bot, "grants": []}),
                5,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].model, Some(model));
        assert!(state.bots[&bot].thinking.is_some());

        // A reset names the one field it clears.
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({"bot": bot, "reset_model": true}),
                6,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].model, None);
        assert!(
            state.bots[&bot].thinking.is_some(),
            "a Model reset leaves the level alone"
        );

        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({"bot": bot, "reset_thinking": true}),
                7,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].thinking, None);
    }

    #[test]
    fn a_bot_update_changes_only_what_it_names() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);

        state
            .apply(&event(
                EventKind::BotUpdated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "full_access": true,
                    "full_access_version": FULL_ACCESS_CONSENT_VERSION,
                    "grants": ["/data/shared"],
                }),
                4,
            ))
            .unwrap();
        assert!(state.bots[&bot].full_access);
        assert_eq!(state.bots[&bot].grants, vec!["/data/shared".to_owned()]);

        state
            .apply(&event(
                EventKind::BotUpdated,
                Author::User(owner),
                serde_json::json!({"bot": bot, "grants": []}),
                5,
            ))
            .unwrap();
        assert!(
            state.bots[&bot].full_access,
            "an update leaves other fields"
        );
        assert!(state.bots[&bot].grants.is_empty());
    }

    #[test]
    fn a_run_access_is_pinned_when_it_starts() {
        let owner = Id::new();
        let (computer, bot_id, chat) = (Id::new(), Id::new(), Id::new());
        let (run, command, message) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot_id, chat, computer);
        let bot = Author::Bot(bot_id);
        let run_data = serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot_id,
            "command": command,
            "message": message,
        });
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                bot,
                owner,
                run_data.clone(),
                4,
            ))
            .unwrap();
        state
            .apply(&event(EventKind::RunStarted, bot, run_data, 5))
            .unwrap();
        state
            .apply(&event(
                EventKind::RunAccess,
                bot,
                serde_json::json!({
                    "run": run,
                    "full_access": false,
                    "grants": ["/data/shared"],
                }),
                6,
            ))
            .unwrap();

        // A change to the Bot after the start applies to the next run.
        state
            .apply(&event(
                EventKind::BotUpdated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot_id,
                    "full_access": true,
                    "full_access_version": FULL_ACCESS_CONSENT_VERSION,
                    "grants": ["/etc"],
                }),
                7,
            ))
            .unwrap();
        assert!(state.bots[&bot_id].full_access);
        assert_eq!(
            state.runs[&run].access,
            Some(AccessView {
                full_access: false,
                grants: vec!["/data/shared".to_owned()],
                cwd_writable: false,
            }),
            "the run keeps the access it started with"
        );

        // The access is recorded once, and only after the run starts.
        assert!(
            state
                .apply(&event(
                    EventKind::RunAccess,
                    bot,
                    serde_json::json!({"run": run, "full_access": true, "grants": []}),
                    8,
                ))
                .is_err(),
            "a run's access is recorded once"
        );
        assert!(
            state
                .apply(&event(
                    EventKind::RunAccess,
                    bot,
                    serde_json::json!({"run": Id::new(), "full_access": true, "grants": []}),
                    9,
                ))
                .is_err(),
            "a run's access needs a run that started"
        );
    }

    #[test]
    fn a_full_access_from_an_old_record_replays_as_granted() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        let user = Author::User(owner);

        // A record written before the owner's answer was versioned never
        // widens access on replay: the Bot restores as granted.
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({"bot": bot, "full_access": true}),
                4,
            ))
            .unwrap();
        assert!(
            !state.bots[&bot].full_access,
            "an unversioned full access restores as granted"
        );

        // Only a versioned answer turns it on.
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({
                    "bot": bot,
                    "full_access": true,
                    "full_access_version": FULL_ACCESS_CONSENT_VERSION + 1,
                }),
                5,
            ))
            .unwrap();
        assert!(
            !state.bots[&bot].full_access,
            "a consent this build does not know restores as granted"
        );
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({
                    "bot": bot,
                    "full_access": true,
                    "full_access_version": FULL_ACCESS_CONSENT_VERSION,
                }),
                6,
            ))
            .unwrap();
        assert!(
            state.bots[&bot].full_access,
            "the versioned answer allows it"
        );
        state
            .apply(&event(
                EventKind::BotUpdated,
                user,
                serde_json::json!({"bot": bot, "full_access": false}),
                7,
            ))
            .unwrap();
        assert!(
            !state.bots[&bot].full_access,
            "turning it off needs no consent"
        );
    }

    #[test]
    fn a_removal_keeps_what_finishing_its_cleanup_needs() {
        let owner = Id::new();
        let space_server = Id::new();
        let user_server = Id::new();
        // The events the record holds: two servers connect, then both leave.
        let record = [
            event(
                EventKind::McpServerAdded,
                Author::User(owner),
                serde_json::json!({
                    "server": space_server,
                    "name": "docs",
                    "url": "https://example.com/mcp",
                    "scope": "space",
                    "by": owner,
                }),
                1,
            ),
            event(
                EventKind::McpServerAdded,
                Author::User(owner),
                serde_json::json!({
                    "server": user_server,
                    "name": "mine",
                    "url": "https://example.com/mine",
                    "scope": "user",
                    "user": owner,
                    "by": owner,
                }),
                2,
            ),
            event(
                EventKind::McpServerRemoved,
                Author::User(owner),
                serde_json::json!({"server": space_server}),
                3,
            ),
            event(
                EventKind::McpServerRemoved,
                Author::User(owner),
                serde_json::json!({"server": user_server}),
                4,
            ),
        ];
        // A Space start rebuilds the projection by replaying the record.
        let mut state = State::default();
        for event in &record {
            state.apply(event).unwrap();
        }

        assert!(state.mcp(space_server).is_none());
        let space_removed = state
            .removed_mcp(space_server)
            .expect("a replay keeps the Space's server that left");
        assert_eq!(space_removed.name, "docs");
        assert_eq!(space_removed.scope, McpScope::Space);
        assert_eq!(space_removed.user, None);

        let user_removed = state
            .removed_mcp(user_server)
            .expect("a replay keeps the User's server that left");
        assert_eq!(user_removed.name, "mine");
        assert_eq!(user_removed.scope, McpScope::User);
        assert_eq!(user_removed.user, Some(owner));

        // A removal applied twice changes nothing: the second finds no server
        // to remove and leaves the index as it was.
        for event in &record[2..] {
            state.apply(event).unwrap();
        }
        assert_eq!(
            state
                .removed_mcp(space_server)
                .map(|view| view.name.as_str()),
            Some("docs")
        );
    }

    #[test]
    fn a_stdio_server_projects_its_launch_configuration() {
        let owner = Id::new();
        let http = Id::new();
        let stdio = Id::new();
        let mut state = State::default();
        for event in [
            event(
                EventKind::McpServerAdded,
                Author::User(owner),
                serde_json::json!({
                    "server": http,
                    "name": "docs",
                    "url": "https://example.com/mcp",
                    "headers": {"X-Tenant": "public"},
                    "scope": "space",
                    "by": owner,
                }),
                1,
            ),
            event(
                EventKind::McpServerAdded,
                Author::User(owner),
                serde_json::json!({
                    "server": stdio,
                    "name": "local",
                    "command": "./bin/server",
                    "args": ["--data", "${PLUGIN_DATA}/docs"],
                    "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"},
                    "cwd": "work",
                    "data_cwd": true,
                    "scope": "space",
                    "by": owner,
                }),
                2,
            ),
        ] {
            state.apply(&event).unwrap();
        }

        let view = state.mcp(http).expect("the HTTP server is connected");
        assert_eq!(view.transport(), McpTransport::StreamableHttp);
        assert_eq!(view.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(view.command, None);
        assert_eq!(view.stdio(), None);

        let view = state.mcp(stdio).expect("the stdio server is connected");
        assert_eq!(view.transport(), McpTransport::Stdio);
        assert_eq!(view.url, None);
        assert_eq!(view.command.as_deref(), Some("./bin/server"));
        assert_eq!(view.args, ["--data", "${PLUGIN_DATA}/docs"]);
        assert_eq!(
            view.env.get("CONFIG").map(String::as_str),
            Some("${PLUGIN_ROOT}/config.json")
        );
        assert_eq!(view.cwd.as_deref(), Some("work"));
        assert!(view.data_cwd);
        let stdio = view.stdio().expect("the launch configuration is kept");
        assert_eq!(stdio.command, "./bin/server");
        assert_eq!(stdio.cwd.as_deref(), Some("work"));
        assert!(stdio.data_cwd);
    }

    #[test]
    fn an_old_hosted_computer_replays_as_exclusive_and_a_local_one_shared() {
        let owner = Id::new();
        let mut state = State::default();
        let hosted = Id::new();
        let local = Id::new();
        for (computer, kind) in [(hosted, "managed"), (local, "real")] {
            state
                .apply(&event(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": kind,
                        "workspace": "/tmp/workspace",
                    }),
                    1,
                ))
                .unwrap();
        }
        assert_eq!(state.computers[&hosted].sharing, ComputerSharing::Exclusive);
        assert_eq!(state.computers[&local].sharing, ComputerSharing::Shared);
        assert_eq!(state.computers[&hosted].name, "Computer");
        assert!(!state.computers[&hosted].space);
    }

    #[test]
    fn a_computer_update_changes_sharing() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                    "name": "Build Box",
                    "sharing": "exclusive",
                    "space": false,
                }),
                4,
            ))
            .unwrap();
        assert_eq!(
            state.computers[&computer].sharing,
            ComputerSharing::Exclusive
        );
        state
            .apply(&event(
                EventKind::ComputerUpdated,
                Author::User(owner),
                serde_json::json!({"computer": computer, "sharing": "shared"}),
                5,
            ))
            .unwrap();
        assert_eq!(state.computers[&computer].sharing, ComputerSharing::Shared);
    }

    #[test]
    fn a_second_bot_on_an_exclusive_computer_is_refused_on_replay() {
        let owner = Id::new();
        let (computer, first, second) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, first, Id::new(), computer);
        let error = state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": second,
                    "owner": owner,
                    "name": "Other",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                4,
            ))
            .unwrap_err();
        assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
    }

    #[test]
    fn an_exclusive_update_with_two_bots_is_refused_on_replay() {
        let owner = Id::new();
        let (computer, first, second) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, first, Id::new(), computer);
        // The old Hosted Computer starts exclusive; make it shared before a
        // second Bot can join, then try to take sharing back.
        state
            .apply(&event(
                EventKind::ComputerUpdated,
                Author::User(owner),
                serde_json::json!({"computer": computer, "sharing": "shared"}),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": second,
                    "owner": owner,
                    "name": "Other",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                5,
            ))
            .unwrap();
        let error = state
            .apply(&event(
                EventKind::ComputerUpdated,
                Author::User(owner),
                serde_json::json!({"computer": computer, "sharing": "exclusive"}),
                6,
            ))
            .unwrap_err();
        assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
    }

    #[test]
    fn a_space_computer_cannot_become_exclusive_on_replay() {
        let owner = Id::new();
        let computer = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                    "name": "Space Computer",
                    "sharing": "shared",
                    "space": true,
                }),
                1,
            ))
            .unwrap();
        let error = state
            .apply(&event(
                EventKind::ComputerUpdated,
                Author::User(owner),
                serde_json::json!({"computer": computer, "sharing": "exclusive"}),
                2,
            ))
            .unwrap_err();
        assert_eq!(error, "the Space Computer stays shared");
    }

    #[test]
    fn a_computer_update_comes_from_its_owner_on_replay() {
        let owner = Id::new();
        let stranger = Id::new();
        let computer = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                    "name": "Box",
                    "sharing": "exclusive",
                }),
                1,
            ))
            .unwrap();
        let error = state
            .apply(&event(
                EventKind::ComputerUpdated,
                Author::User(stranger),
                serde_json::json!({"computer": computer, "sharing": "shared"}),
                2,
            ))
            .unwrap_err();
        assert_eq!(error, "a Computer update comes from its owner");
    }

    #[test]
    fn a_local_computer_cannot_change_sharing_on_replay() {
        let owner = Id::new();
        let computer = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
        let error = state
            .apply(&event(
                EventKind::ComputerUpdated,
                Author::User(owner),
                serde_json::json!({"computer": computer, "sharing": "exclusive"}),
                2,
            ))
            .unwrap_err();
        assert_eq!(error, "only a Hosted Computer changes sharing");
    }

    #[test]
    fn an_old_computer_kind_replays_as_the_current_name() {
        let owner = Id::new();
        let mut state = State::default();
        for (seq, recorded, expected) in [(1, "real", "local"), (2, "managed", "hosted")] {
            let computer = Id::new();
            state
                .apply(&event(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": recorded,
                        "workspace": "/tmp/workspace",
                    }),
                    seq,
                ))
                .unwrap();
            assert_eq!(state.computers[&computer].kind, expected, "{recorded}");
        }
    }

    /// A Space with one owner, one Bot, and its Chat with the owner.
    fn bot_state(seq: i64) -> (State, Id, Id, Id) {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                seq + 1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                seq + 2,
            ))
            .unwrap();

        (state, owner, bot, chat)
    }

    /// One memory write as the record keeps it.
    #[allow(clippy::too_many_arguments)]
    fn memory_added(
        memory: Id,
        bot: Id,
        kind: &str,
        scope: &str,
        scope_id: Option<Id>,
        author: Id,
        author_bot: bool,
        acting: Id,
        text: &str,
        replaces: &[Id],
    ) -> serde_json::Value {
        serde_json::json!({
            "memory": memory,
            "bot": bot,
            "kind": kind,
            "scope": scope,
            "scope_id": scope_id,
            "author": author,
            "author_bot": author_bot,
            "acting": acting,
            "source": Id::new(),
            "source_kind": "run",
            "text": text,
            "replaces": replaces,
        })
    }

    #[test]
    fn a_memory_entry_projects_and_a_write_supersedes_what_it_replaces() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let rule = Id::new();
        let note = Id::new();
        // The owner's words gave a rule; the Bot wrote a note acting for the
        // owner. The note replaces the rule.
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    rule,
                    bot,
                    "rule",
                    "owner",
                    None,
                    owner,
                    false,
                    owner,
                    "Keep the deploy notes current.",
                    &[],
                ),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    note,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "The deploy lives in eng/deploy.md.",
                    &[rule],
                ),
                5,
            ))
            .unwrap();

        let memories = state.memories_of(bot);
        assert_eq!(memories.len(), 2);
        assert!(
            memories[0].superseded,
            "the replaced rule no longer applies"
        );
        assert_eq!(memories[0].superseded_by, Some(note));
        assert!(memories[1].superseded_by.is_none());
        assert_eq!(
            state.active_memories_of(bot).len(),
            1,
            "a replaced entry applies to nothing"
        );
        assert_eq!(
            state.memory_used(bot, MemoryKind::Note),
            "The deploy lives in eng/deploy.md.".len()
        );
        assert_eq!(state.memory_used(bot, MemoryKind::Rule), 0);
    }

    #[test]
    fn a_memory_entry_removal_leaves_no_entry_behind() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let memory = Id::new();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    memory,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "note",
                    &[],
                ),
                4,
            ))
            .unwrap();
        // The owner removes any entry; the removal event is the owner's.
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"memory": memory}),
                5,
            ))
            .unwrap();

        assert!(state.memories.is_empty());
        assert!(state.active_memories_of(bot).is_empty());
    }

    #[test]
    fn a_memory_write_replaces_only_entries_the_acting_user_can_remove() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let alice = Id::new();
        let bob = Id::new();
        // The Bot is shared, so another User may hold a Chat with it.
        state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
        // A User's rule in that User's Chat; Bob acts for nobody.
        let chat = Id::new();
        let rule = Id::new();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(alice),
                serde_json::json!({"chat": chat, "owner": alice, "bot": bot}),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    rule,
                    bot,
                    "rule",
                    "user",
                    Some(chat),
                    alice,
                    false,
                    alice,
                    "Alice's rule",
                    &[],
                ),
                5,
            ))
            .unwrap();

        // Bob does not write in Alice's Chat; the owner replaces Alice's rule
        // with an owner entry. A refused write leaves the projection as it
        // was.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    bob,
                    memory_added(
                        Id::new(),
                        bot,
                        "note",
                        "user",
                        Some(chat),
                        bot,
                        true,
                        bob,
                        "replacement",
                        &[rule]
                    ),
                    6,
                ))
                .is_err()
        );
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "replacement",
                    &[rule],
                ),
                7,
            ))
            .unwrap();
        assert!(
            state
                .memories
                .iter()
                .any(|entry| entry.memory == rule && entry.superseded),
            "the owner's write replaced the rule"
        );
    }

    #[test]
    fn a_memory_answer_projects_and_reads_by_its_call() {
        let (mut state, owner, bot, chat) = bot_state(1);
        let run = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
                4,
            ))
            .unwrap();
        // The Bot records the answer of its second step's first call.
        state
            .apply(&acted_event(
                EventKind::MemoryAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "call": "call-1",
                    "answer": "{\"removed\": []}",
                }),
                5,
            ))
            .unwrap();

        assert_eq!(
            state.memory_answer(run, 2, "call-1"),
            Some("{\"removed\": []}")
        );
        assert_eq!(state.memory_answer(run, 2, "call-2"), None);
        assert_eq!(state.memory_answer(run, 1, "call-1"), None);

        // The run's Bot writes the answer, for the User the run acts for.
        let other = Id::new();
        let answer = |author: Author, acting: Id| {
            acted_event(
                EventKind::MemoryAnswered,
                author,
                acting,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "call": "call-3",
                    "answer": "{}",
                }),
                6,
            )
        };
        assert!(state.apply(&answer(Author::User(owner), owner)).is_err());
        assert!(state.apply(&answer(Author::Bot(other), other)).is_err());
        assert!(state.apply(&answer(Author::Bot(bot), other)).is_err());
        // A duplicated answer is refused: one call answers once.
        assert!(state.apply(&answer(Author::Bot(bot), owner)).is_ok());
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAnswered,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "step": 3,
                        "call": "call-3",
                        "answer": "{}",
                    }),
                    7,
                ))
                .is_err()
        );
    }

    #[test]
    fn a_plan_write_projects_and_reads_by_its_call() {
        let (mut state, owner, bot, chat) = bot_state(1);
        let run = Id::new();
        for (kind, seq) in [(EventKind::RunQueued, 4), (EventKind::RunStarted, 5)] {
            state
                .apply(&acted_event(
                    kind,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                    seq,
                ))
                .unwrap();
        }
        // Each reply asks for a plan write, and keeps the list it asked for so
        // the projection can check the write against it.
        let reply = |step: u32, call: &str, entries: serde_json::Value, refused: Option<&str>| {
            acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": step,
                    "content": null,
                    "calls": [{
                        "call": call,
                        "tool": "plan",
                        "arguments": {"entries": entries},
                        "refused": refused,
                    }],
                    "usage": null,
                }),
                6,
            )
        };
        state
            .apply(&reply(
                1,
                "call-1",
                serde_json::json!([
                    {"title": "Read the receipts", "state": "done"},
                    {"title": "Buy the pass", "state": "doing"},
                ]),
                None,
            ))
            .unwrap();
        state
            .apply(&reply(
                2,
                "call-2",
                serde_json::json!([{"title": "Email finance", "state": "pending"}]),
                None,
            ))
            .unwrap();
        state
            .apply(&reply(2, "call-5", serde_json::json!([]), None))
            .unwrap();
        // A server's tool may share the name; its call is no record operation.
        let server = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "content": null,
                    "calls": [{
                        "call": "call-3",
                        "tool": "plan",
                        "arguments": {"entries": []},
                        "refused": null,
                        "server": server,
                        "model_name": "mcp__docs__plan",
                    }],
                    "usage": null,
                }),
                7,
            ))
            .unwrap();
        // A refused call never wrote a plan, whatever its arguments name.
        state
            .apply(&reply(
                4,
                "call-6",
                serde_json::json!([]),
                Some("the tool is not offered"),
            ))
            .unwrap();
        // A call whose reply asks for one list, so a write that names another
        // is refused for the list alone and not for being a duplicate.
        state
            .apply(&reply(
                5,
                "call-8",
                serde_json::json!([{"title": "Email finance", "state": "pending"}]),
                None,
            ))
            .unwrap();

        let plan = |step: u32, call: &str, entries: serde_json::Value| {
            acted_event(
                EventKind::RunPlanned,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": step,
                    "call": call,
                    "entries": entries,
                }),
                8,
            )
        };
        // The first write puts the whole list on the run.
        assert!(
            state
                .apply(&plan(
                    1,
                    "call-1",
                    serde_json::json!([
                        {"title": "Read the receipts", "state": "done"},
                        {"title": "Buy the pass", "state": "doing"},
                    ]),
                ))
                .is_ok()
        );
        let write = state.plan_write(run, 1, "call-1").expect("the call wrote");
        assert_eq!(write.len(), 2);
        assert_eq!(write[0].title, "Read the receipts");
        assert_eq!(
            state.runs.get(&run).unwrap().plan,
            write,
            "the run shows the plan it holds now"
        );
        // The Chat list carries the followed Run's progress, so a page that
        // opens later shows it without reading the Run.
        assert_eq!(
            state.chats.get(&chat).unwrap().plan,
            Some(PlanProgress { done: 1, total: 2 })
        );
        assert_eq!(state.plan_write(run, 1, "call-2"), None);

        // A later write replaces the whole list; the earlier one still
        // replays for its own call.
        assert!(
            state
                .apply(&plan(
                    2,
                    "call-2",
                    serde_json::json!([{"title": "Email finance", "state": "pending"}]),
                ))
                .is_ok()
        );
        assert_eq!(state.runs.get(&run).unwrap().plan.len(), 1);
        assert_eq!(state.plan_write(run, 1, "call-1").unwrap().len(), 2);
        assert_eq!(state.plan_write(run, 2, "call-2").unwrap().len(), 1);

        // A write the call's arguments do not name, a write for a call owned
        // by a server, a write for a refused call, and a write for a step
        // whose reply never asked are all refused, and change nothing.
        for (step, call, entries) in [
            (
                5,
                "call-8",
                serde_json::json!([{"title": "Other", "state": "done"}]),
            ),
            (3, "call-3", serde_json::json!([])),
            (4, "call-6", serde_json::json!([])),
            (6, "call-7", serde_json::json!([])),
        ] {
            let before = state.runs.get(&run).unwrap().plan.clone();
            assert!(state.apply(&plan(step, call, entries)).is_err());
            assert_eq!(state.runs.get(&run).unwrap().plan, before);
        }
        assert_eq!(state.plan_write(run, 2, "call-2").unwrap().len(), 1);
        assert_eq!(state.plan_write(run, 3, "call-3"), None);
        assert_eq!(state.plan_write(run, 4, "call-6"), None);
        assert_eq!(
            state.plan_write(run, 5, "call-8"),
            None,
            "a write that names another list than its call asked for changes nothing"
        );

        // A duplicate changes neither the replay list nor the run's plan.
        assert!(
            state
                .apply(&plan(
                    1,
                    "call-1",
                    serde_json::json!([
                        {"title": "Read the receipts", "state": "done"},
                        {"title": "Buy the pass", "state": "doing"},
                    ]),
                ))
                .is_err()
        );
        assert_eq!(state.plan_write(run, 1, "call-1").unwrap().len(), 2);
        assert_eq!(state.runs.get(&run).unwrap().plan.len(), 1);

        // An empty list clears the plan the run shows now.
        assert!(
            state
                .apply(&plan(2, "call-5", serde_json::json!([])))
                .is_ok()
        );
        assert!(state.runs.get(&run).unwrap().plan.is_empty());
        assert_eq!(state.chats.get(&chat).unwrap().plan, None);
        assert_eq!(state.plan_write(run, 2, "call-5"), Some([].as_slice()));

        // The run's Bot writes its plan, for the User the run acts for.
        let other = Id::new();
        let write = |author: Author, acting: Id| {
            acted_event(
                EventKind::RunPlanned,
                author,
                acting,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "call": "call-5",
                    "entries": [],
                }),
                9,
            )
        };
        assert!(state.apply(&write(Author::User(owner), owner)).is_err());
        assert!(state.apply(&write(Author::Bot(other), other)).is_err());
        assert!(state.apply(&write(Author::Bot(bot), other)).is_err());

        // A plan belongs to a run the record holds.
        let missing = acted_event(
            EventKind::RunPlanned,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "call": "call-1",
                "entries": [],
            }),
            10,
        );
        assert!(state.apply(&missing).is_err());

        // A finished run takes no plan write, and its per-call replay lists
        // are released while the run keeps the newest.
        let finished = acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "succeeded", "reply": null, "usage": null}),
            11,
        );
        state.apply(&finished).unwrap();
        assert!(
            state
                .apply(&plan(2, "call-5", serde_json::json!([])))
                .is_err()
        );
        assert_eq!(
            state.plan_write(run, 2, "call-5"),
            None,
            "a finished run releases the per-call lists"
        );
        assert!(
            state.runs.get(&run).unwrap().plan.is_empty(),
            "the run keeps the plan `run_show` reads"
        );
        assert_eq!(state.chats.get(&chat).unwrap().plan, None);
    }

    #[test]
    fn a_memory_entry_scope_follows_the_conversation() {
        let (mut state, owner, bot, chat) = bot_state(1);
        // The Bot is shared, so another User's Chat may exist.
        state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
        // The owner writes owner entries; another User's entry lives in that
        // User's own Chat with the Bot.
        let note = Id::new();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    owner,
                    memory_added(
                        note,
                        bot,
                        "note",
                        "owner",
                        None,
                        bot,
                        true,
                        owner,
                        "owner's note",
                        &[],
                    ),
                    4,
                ))
                .is_ok()
        );

        let alice = Id::new();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    alice,
                    memory_added(
                        Id::new(),
                        bot,
                        "note",
                        "user",
                        Some(chat),
                        bot,
                        true,
                        alice,
                        "not Alice's Chat",
                        &[],
                    ),
                    5,
                ))
                .is_err(),
            "the owner's Chat is not the acting User's Chat"
        );

        let alice_chat = Id::new();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(alice),
                serde_json::json!({"chat": alice_chat, "owner": alice, "bot": bot}),
                6,
            ))
            .unwrap();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    alice,
                    memory_added(
                        Id::new(),
                        bot,
                        "note",
                        "user",
                        Some(alice_chat),
                        bot,
                        true,
                        alice,
                        "Alice's note",
                        &[],
                    ),
                    7,
                ))
                .is_ok()
        );
        // The owner does not write a user entry in Alice's Chat.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    owner,
                    memory_added(
                        Id::new(),
                        bot,
                        "note",
                        "user",
                        Some(alice_chat),
                        bot,
                        true,
                        owner,
                        "owner's user entry",
                        &[],
                    ),
                    8,
                ))
                .is_err()
        );
        // A non-owner never writes an owner entry.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    alice,
                    memory_added(
                        Id::new(),
                        bot,
                        "note",
                        "owner",
                        None,
                        bot,
                        true,
                        alice,
                        "Alice's owner entry",
                        &[],
                    ),
                    9,
                ))
                .is_err()
        );
    }

    #[test]
    fn a_bot_removes_its_notes_but_never_a_rule() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let rule = Id::new();
        let note = Id::new();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    rule,
                    bot,
                    "rule",
                    "owner",
                    None,
                    owner,
                    false,
                    owner,
                    "rule",
                    &[],
                ),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    note,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "note",
                    &[],
                ),
                5,
            ))
            .unwrap();

        // A Bot's removal of a rule is refused, even for its owner.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryRemoved,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({"memory": rule}),
                    6,
                ))
                .is_err()
        );
        // The Bot removes its own note for the User it acts for.
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::Bot(bot),
                owner,
                serde_json::json!({"memory": note}),
                7,
            ))
            .unwrap();
        assert!(state.memories.iter().all(|entry| entry.memory != note));
    }

    #[test]
    fn a_memory_removal_belongs_to_a_user_who_may_clear_it() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let memory = Id::new();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    memory,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "owner's note",
                    &[],
                ),
                4,
            ))
            .unwrap();

        let stranger = Id::new();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryRemoved,
                    Author::User(stranger),
                    stranger,
                    serde_json::json!({"memory": memory}),
                    5,
                ))
                .is_err(),
            "a stranger never removes another User's note"
        );
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"memory": memory}),
                6,
            ))
            .unwrap();
        assert!(state.memories.is_empty());
    }

    #[test]
    fn a_replaced_memory_entry_cannot_be_removed() {
        let (mut state, owner, bot, _chat) = bot_state(1);
        let first = Id::new();
        let second = Id::new();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    first,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "first",
                    &[],
                ),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    second,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "second",
                    &[first],
                ),
                5,
            ))
            .unwrap();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::MemoryRemoved,
                    Author::User(owner),
                    owner,
                    serde_json::json!({"memory": first}),
                    6,
                ))
                .is_err(),
            "an entry that no longer applies cannot be removed"
        );
    }

    /// One Model entry of a Provider event, in the shape a record written
    /// before Models carried a thinking mapping holds.
    fn legacy_model(
        id: Id,
        name: &str,
        thinks: bool,
        levels: serde_json::Value,
        context_limit: u32,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "name": name,
            "context_limit": context_limit,
            "max_output": 100,
            "reads_images": false,
            "thinks": thinks,
            "thinking_levels": levels,
        })
    }

    /// Asserts the view of a Model replayed from a record before `off` existed.
    fn assert_legacy_thinking(state: &State, model: Id, expected: &[neha::surface::ThinkingLevel]) {
        let view = state.models.get(&model).expect("the replayed Model");
        assert_eq!(view.accepted_thinking(), expected, "accepted levels");
        assert_eq!(
            view.thinking_levels,
            {
                let mut old: Vec<neha::surface::ThinkingLevel> = expected
                    .iter()
                    .copied()
                    .filter(|level| *level != neha::surface::ThinkingLevel::Off)
                    .collect();
                if old.len() == super::LEGACY_THINKING_LEVELS.len() {
                    old.clear();
                }
                old
            },
            "the older reader's level list"
        );
        if expected.is_empty() {
            assert!(!view.thinks);
            assert_eq!(view.thinking, None);
        } else {
            let thinking = view.thinking.as_ref().expect("a materialized mapping");
            assert!(!thinking.accepts(neha::surface::ThinkingLevel::Off));
        }
    }

    #[test]
    fn a_replayed_provider_added_event_keeps_its_legacy_thinking_levels() {
        use neha::surface::{ThinkingApi, ThinkingLevel};

        let owner = Id::new();
        let provider = Id::new();
        let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ProviderAdded,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:9000/v1",
                    "models": [
                        legacy_model(restricted, "restricted", true, serde_json::json!(["low", "high"]), 1000),
                        legacy_model(every, "every", true, serde_json::json!([]), 1000),
                        legacy_model(plain, "plain", false, serde_json::json!([]), 1000),
                    ],
                    "default_model": restricted,
                }),
                1,
            ))
            .unwrap();

        // A list means exactly those levels; a thinking Model that lists none
        // means the five levels of its time, never `off`.
        assert_legacy_thinking(
            &state,
            restricted,
            &[ThinkingLevel::Low, ThinkingLevel::High],
        );
        assert_legacy_thinking(&state, every, &super::LEGACY_THINKING_LEVELS);
        assert_legacy_thinking(&state, plain, &[]);
        let restricted_view = &state.models[&restricted];
        assert_eq!(
            restricted_view
                .thinking
                .as_ref()
                .unwrap()
                .api_for(ThinkingLevel::Low),
            Some(Some(&ThinkingApi::Text("low".to_owned()))),
            "a materialized level sends the protocol's default value"
        );
        let every_view = &state.models[&every];
        assert_eq!(
            every_view
                .thinking
                .as_ref()
                .unwrap()
                .api_for(ThinkingLevel::Max),
            Some(Some(&ThinkingApi::Text("max".to_owned())))
        );
    }

    /// A Space with an owner, a Bot, its Computer, and the owner's Chat.
    ///
    /// The owner is a joined User as well, so an event that names the owner of
    /// a Vault entry can project.
    fn vault_state() -> (State, Id, Id, Id) {
        let (mut state, owner, bot, chat) = bot_state(1);
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                0,
            ))
            .unwrap();

        (state, owner, bot, chat)
    }

    /// Queues one run of a known Bot and Chat.
    fn queue_run(state: &mut State, owner: Id, bot: Id, chat: Id, run: Id, seq: i64) {
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }

    /// One credential request as the record keeps it.
    #[allow(clippy::too_many_arguments)]
    fn vault_requested(
        request: Id,
        run: Id,
        chat: Id,
        bot: Id,
        acting: Id,
        name: &str,
        replace: Option<Id>,
    ) -> serde_json::Value {
        serde_json::json!({
            "request": request,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "step": 1,
            "index": 0,
            "call": "call-1",
            "kind": "secret",
            "name": name,
            "label": "Site API key",
            "purpose": "Use it to call the site.",
            "replace": replace,
        })
    }

    /// One saved entry as the record keeps it.
    fn vault_saved(
        entry: Id,
        owner: Id,
        name: &str,
        bots: VaultBots,
        request: Option<Id>,
        replaced: Option<Id>,
    ) -> serde_json::Value {
        serde_json::json!({
            "entry": entry,
            "owner": owner,
            "kind": "secret",
            "name": name,
            "label": "Site API key",
            "hint": "Use it to call the site.",
            "bots": bots,
            "request": request,
            "replaced": replaced,
        })
    }

    #[test]
    fn a_vault_request_waits_and_its_save_resumes_the_run() {
        let (mut state, owner, bot, chat) = vault_state();
        let run = Id::new();
        let request = Id::new();
        queue_run(&mut state, owner, bot, chat, run, 4);
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                vault_requested(request, run, chat, bot, owner, "site-api-key", None),
                5,
            ))
            .unwrap();

        let view = state
            .vault_requests
            .get(&request)
            .expect("a recorded request");
        assert_eq!(view.run, run);
        assert_eq!(view.kind, VaultKind::Secret);
        assert!(view.pending());
        assert_eq!(state.vault_requests_for(owner), vec![view]);
        assert_eq!(state.vault_requests_for(Id::new()).len(), 0);
        assert_eq!(state.runs[&run].status, RunStatus::Waiting);
        assert_eq!(state.runs[&run].vault_request, Some(request));
        assert_eq!(
            state.chats[&chat].status,
            ChatStatus::Waiting,
            "the Chat waits on the card"
        );
        assert!(!state.is_resumable(&state.runs[&run]));

        // The User saves the entry: the run continues, and the request waits
        // for the Bot's answer while it does not wait for the User.
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(
                    request,
                    owner,
                    "site-api-key",
                    VaultBots::Chosen(vec![bot]),
                    Some(request),
                    None,
                ),
                6,
            ))
            .unwrap();
        let entry = state.vault_entry(request).expect("the saved entry");
        assert_eq!(entry.owner, owner);
        assert_eq!(entry.bots, VaultBots::Chosen(vec![bot]));
        assert!(state.vault_requests[&request].saved);
        assert_eq!(state.runs[&run].status, RunStatus::Running);
        assert_eq!(state.runs[&run].vault_request, Some(request));
        assert_eq!(
            state.saved_vault_request(run),
            state.vault_requests.get(&request)
        );
        assert_eq!(
            state.vault_request_for(run),
            state.vault_requests.get(&request)
        );
        assert_eq!(
            state.vault_requests_for(owner).len(),
            0,
            "a saved request is not pending"
        );
        assert!(
            state.is_resumable(&state.runs[&run]),
            "a saved request is what a run resumes from"
        );

        // The Bot records its answer and no longer waits.
        state
            .apply(&acted_event(
                EventKind::VaultAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "call": "call-1",
                    "answer": "Saved the Vault entry \"site-api-key\".",
                }),
                7,
            ))
            .unwrap();
        assert_eq!(
            state.vault_answer(run, 1, "call-1"),
            Some("Saved the Vault entry \"site-api-key\".")
        );
        assert_eq!(state.vault_answer(run, 2, "call-1"), None);
        assert!(state.vault_requests[&request].answered);
        assert_eq!(state.runs[&run].vault_request, None);
        assert_eq!(state.saved_vault_request(run), None);
        assert!(!state.is_resumable(&state.runs[&run]));
        assert_eq!(state.chats[&chat].status, ChatStatus::Working);
    }

    #[test]
    fn a_vault_request_names_its_run_and_what_it_replaces() {
        let (mut state, owner, bot, chat) = vault_state();
        let run = Id::new();
        let other_run = Id::new();
        let request = Id::new();
        let existing = Id::new();
        queue_run(&mut state, owner, bot, chat, run, 4);
        queue_run(&mut state, owner, bot, chat, other_run, 5);
        // The owner already holds the entry the request names.
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(existing, owner, "site-api-key", VaultBots::All, None, None),
                6,
            ))
            .unwrap();
        let requested = |run: Id, request: Id, replace: Option<Id>| {
            vault_requested(request, run, chat, bot, owner, "site-api-key", replace)
        };
        // A request that names a taken name without replacing it, or replaces
        // an entry its owner does not hold, is refused.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    owner,
                    requested(run, request, None),
                    7,
                ))
                .is_err(),
            "the name is taken"
        );
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    owner,
                    requested(run, request, Some(Id::new())),
                    8,
                ))
                .is_err(),
            "the replacement names another entry"
        );
        // The same request twice, a request from another Bot, and a request
        // that names a run another Bot works are refused too.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    owner,
                    requested(run, request, Some(existing)),
                    9,
                ))
                .is_ok()
        );
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    owner,
                    requested(run, request, Some(existing)),
                    10,
                ))
                .is_err(),
            "a request is recorded once"
        );
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(Id::new()),
                    owner,
                    requested(other_run, Id::new(), Some(existing)),
                    11,
                ))
                .is_err(),
            "another Bot writes no request of this run"
        );
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    Id::new(),
                    vault_requested(Id::new(), other_run, chat, bot, owner, "other-key", None,),
                    12,
                ))
                .is_err(),
            "the request names the User the run acts for"
        );
        assert_eq!(state.vault_requests.len(), 1);
        assert_eq!(state.runs[&other_run].status, RunStatus::Queued);

        // Saving over the taken name without the replacement is refused, and
        // so is a save that does not keep what its request asked for.
        let new = Id::new();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    owner,
                    vault_saved(
                        new,
                        owner,
                        "site-api-key",
                        VaultBots::All,
                        Some(request),
                        None
                    ),
                    13,
                ))
                .is_err()
        );
        let mut wrong_kind = vault_saved(
            new,
            owner,
            "site-api-key",
            VaultBots::All,
            Some(request),
            Some(existing),
        );
        wrong_kind["kind"] = serde_json::json!("key");
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    owner,
                    wrong_kind,
                    14,
                ))
                .is_err(),
            "a save keeps the kind its request asked for"
        );
        // The replacement the request named is the one the save removes.
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(
                    new,
                    owner,
                    "site-api-key",
                    VaultBots::All,
                    Some(request),
                    Some(existing),
                ),
                15,
            ))
            .unwrap();
        assert!(
            state.vault_entry(existing).is_none(),
            "the old entry is gone"
        );
        assert!(state.vault_entry(new).is_some());
        assert_eq!(state.vault_entries_of(owner).len(), 1);
        assert_eq!(state.vault_count(owner), 1);
        assert_eq!(
            state
                .vault_entry_named(owner, "site-api-key")
                .unwrap()
                .entry,
            new
        );
    }

    #[test]
    fn a_replayed_models_updated_event_keeps_its_legacy_thinking_levels() {
        use neha::surface::ThinkingLevel;

        let owner = Id::new();
        let provider = Id::new();
        let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        state
            .apply(&event(
                EventKind::ProviderAdded,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "protocol": "anthropic_messages",
                    "base_url": "http://127.0.0.1:9000/v1",
                    "models": [],
                    "default_model": null,
                }),
                1,
            ))
            .unwrap();

        state
            .apply(&event(
                EventKind::ProviderModelsUpdated,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "models": [
                        legacy_model(restricted, "restricted", true, serde_json::json!(["low", "high"]), 2000),
                        legacy_model(every, "every", true, serde_json::json!([]), 2000),
                        legacy_model(plain, "plain", false, serde_json::json!([]), 2000),
                    ],
                    "default_model": null,
                }),
                2,
            ))
            .unwrap();

        assert_eq!(
            state.models[&restricted].context_limit, 2000,
            "the update's Model fields are applied"
        );
        assert_legacy_thinking(
            &state,
            restricted,
            &[ThinkingLevel::Low, ThinkingLevel::High],
        );
        assert_legacy_thinking(&state, every, &super::LEGACY_THINKING_LEVELS);
        assert_legacy_thinking(&state, plain, &[]);
        // The Provider's recorded protocol decides the values.
        assert_eq!(
            state.models[&restricted]
                .thinking
                .as_ref()
                .unwrap()
                .api_for(ThinkingLevel::Low),
            Some(Some(&neha::surface::ThinkingApi::Tokens(2048)))
        );
    }

    #[test]
    fn a_vault_use_is_only_recorded_for_a_known_bot_and_computer() {
        let (mut state, owner, bot, _chat) = vault_state();
        let computer = state.bots[&bot].computer;
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        let used = |bot: Id, computer: Id| {
            acted_event(
                EventKind::VaultUsed,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
                5,
            )
        };

        assert!(state.apply(&used(bot, computer)).is_ok());
        assert!(state.vault_entry(entry).is_some(), "a use changes no entry");
        assert!(state.apply(&used(Id::new(), computer)).is_err());
        assert!(state.apply(&used(bot, Id::new())).is_err());
    }

    #[test]
    fn a_vault_use_keeps_the_latest_use_of_an_entry() {
        let (mut state, owner, bot, _chat) = vault_state();
        let computer = state.bots[&bot].computer;
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        let used_at = |at: i64, seq: i64| {
            let mut use_event = acted_event(
                EventKind::VaultUsed,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
                seq,
            );
            use_event.at = Timestamp::from_microseconds(at).unwrap();
            use_event
        };

        assert_eq!(
            state.vault_last_use(entry),
            None,
            "an entry that was never used has no last use"
        );
        state.apply(&used_at(1_000_000, 5)).unwrap();
        assert_eq!(
            state.vault_last_use(entry),
            Some((Timestamp::from_microseconds(1_000_000).unwrap(), bot))
        );
        // A later use replaces the earlier timestamp.
        state.apply(&used_at(2_000_000, 6)).unwrap();
        assert_eq!(
            state.vault_last_use(entry),
            Some((Timestamp::from_microseconds(2_000_000).unwrap(), bot))
        );
    }

    #[test]
    fn removing_a_vault_entry_clears_its_last_use() {
        let (mut state, owner, bot, _chat) = vault_state();
        let computer = state.bots[&bot].computer;
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::VaultUsed,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
                5,
            ))
            .unwrap();
        assert!(state.vault_last_use(entry).is_some());

        state
            .apply(&event(
                EventKind::VaultRemoved,
                Author::User(owner),
                serde_json::json!({"entry": entry}),
                6,
            ))
            .unwrap();

        assert_eq!(
            state.vault_last_use(entry),
            None,
            "a removed entry takes its use with it"
        );
    }

    #[test]
    fn a_replacement_save_clears_the_replaced_entrys_last_use() {
        let (mut state, owner, bot, chat) = vault_state();
        let computer = state.bots[&bot].computer;
        let old = Id::new();
        let new = Id::new();
        let run = Id::new();
        let request = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(old, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        queue_run(&mut state, owner, bot, chat, run, 5);
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                vault_requested(request, run, chat, bot, owner, "site-api-key", Some(old)),
                6,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::VaultUsed,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": old, "bot": bot, "computer": computer}),
                7,
            ))
            .unwrap();
        assert!(state.vault_last_use(old).is_some());

        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(
                    new,
                    owner,
                    "site-api-key",
                    VaultBots::All,
                    Some(request),
                    Some(old),
                ),
                8,
            ))
            .unwrap();

        assert!(
            state.vault_entry(old).is_none(),
            "the old entry is replaced"
        );
        assert_eq!(
            state.vault_last_use(old),
            None,
            "a replaced-away entry leaves no history"
        );
        assert_eq!(
            state.vault_last_use(new),
            None,
            "the replacement was never used"
        );
        // The replacement starts its own history only when a Bot uses it.
        state
            .apply(&acted_event(
                EventKind::VaultUsed,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": new, "bot": bot, "computer": computer}),
                9,
            ))
            .unwrap();
        assert!(state.vault_last_use(new).is_some());
    }

    #[test]
    fn a_use_of_a_removed_entry_leaves_no_last_use() {
        let (mut state, owner, bot, _chat) = vault_state();
        let computer = state.bots[&bot].computer;
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::VaultRemoved,
                Author::User(owner),
                serde_json::json!({"entry": entry}),
                5,
            ))
            .unwrap();
        assert!(state.vault_entry(entry).is_none());

        // A use admitted after the removal (between selection and audit) is
        // still evidence of the Computer's exposure, but it is not history for
        // an entry that no longer exists.
        state
            .apply(&acted_event(
                EventKind::VaultUsed,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
                6,
            ))
            .unwrap();

        assert_eq!(state.vault_last_use(entry), None);
        assert!(
            state.vault_use_seen(entry, computer),
            "the Computer's exposure is still recorded"
        );
    }

    #[test]
    fn a_vault_entry_is_removed_by_its_owner_alone() {
        let (mut state, owner, bot, _chat) = vault_state();
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        let stranger = Id::new();
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRemoved,
                    Author::User(stranger),
                    stranger,
                    serde_json::json!({"entry": entry}),
                    5,
                ))
                .is_err(),
            "a stranger removes nothing"
        );
        // The Bot removes an entry for the User it acts for.
        state
            .apply(&acted_event(
                EventKind::VaultRemoved,
                Author::Bot(bot),
                owner,
                serde_json::json!({"entry": entry}),
                6,
            ))
            .unwrap();
        assert!(state.vault_entry(entry).is_none());
        assert!(state.vault_entries_of(owner).is_empty());
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultRemoved,
                    Author::User(owner),
                    owner,
                    serde_json::json!({"entry": entry}),
                    7,
                ))
                .is_err(),
            "a removed entry cannot be removed again"
        );
    }

    #[test]
    fn a_declined_vault_request_clears_the_wait_and_answers_nothing() {
        let (mut state, owner, bot, chat) = vault_state();
        let run = Id::new();
        let request = Id::new();
        queue_run(&mut state, owner, bot, chat, run, 4);
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                vault_requested(request, run, chat, bot, owner, "site-api-key", None),
                5,
            ))
            .unwrap();
        let declined = |user: Id, seq: i64| {
            acted_event(
                EventKind::VaultDeclined,
                Author::User(user),
                user,
                serde_json::json!({"request": request, "run": run, "user": user}),
                seq,
            )
        };

        // Only the acting User declines, and only once.
        let stranger = Id::new();
        assert!(state.apply(&declined(stranger, 6)).is_err());
        state.apply(&declined(owner, 7)).unwrap();
        assert!(state.vault_requests[&request].declined);
        assert!(!state.vault_requests[&request].pending());
        assert_eq!(state.vault_requests_for(owner).len(), 0);
        assert_eq!(state.runs[&run].vault_request, None);
        assert!(state.apply(&declined(owner, 8)).is_err());
        // A declined request takes no answer.
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultAnswered,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "step": 1,
                        "call": "call-1",
                        "answer": "no",
                    }),
                    9,
                ))
                .is_err()
        );
        // The Bot's own failed end decides what the run became.
        state
            .apply(&acted_event(
                EventKind::RunFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "status": "failed", "error": "declined"}),
                10,
            ))
            .unwrap();
        assert_eq!(state.runs[&run].status, RunStatus::Failed);
        assert!(state.vault.is_empty(), "a decline saves no entry");
    }

    #[test]
    fn a_vault_answer_needs_the_runs_bot_and_a_saved_request() {
        let (mut state, owner, bot, chat) = vault_state();
        let run = Id::new();
        let request = Id::new();
        queue_run(&mut state, owner, bot, chat, run, 4);
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                vault_requested(request, run, chat, bot, owner, "site-api-key", None),
                5,
            ))
            .unwrap();
        let answer = |author: Author, acting: Id, seq: i64| {
            acted_event(
                EventKind::VaultAnswered,
                author,
                acting,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "call": "call-1",
                    "answer": "waiting",
                }),
                seq,
            )
        };
        // The request is not saved yet, and only the run's Bot answers.
        assert!(state.apply(&answer(Author::Bot(bot), owner, 6)).is_err());
        assert!(state.apply(&answer(Author::User(owner), owner, 7)).is_err());
        assert!(
            state
                .apply(&answer(Author::Bot(Id::new()), owner, 8))
                .is_err()
        );
        assert_eq!(state.vault_answer(run, 1, "call-1"), None);

        // Once the User saved the entry, the Bot's answer lands.
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(
                    request,
                    owner,
                    "site-api-key",
                    VaultBots::Chosen(vec![bot]),
                    Some(request),
                    None,
                ),
                9,
            ))
            .unwrap();
        state.apply(&answer(Author::Bot(bot), owner, 10)).unwrap();
        assert_eq!(state.vault_answer(run, 1, "call-1"), Some("waiting"));
        assert!(state.vault_requests[&request].answered);
        assert_eq!(state.runs[&run].vault_request, None);
    }

    #[test]
    fn a_vault_call_without_a_card_still_records_its_answer() {
        let (mut state, owner, bot, chat) = vault_state();
        let run = Id::new();
        queue_run(&mut state, owner, bot, chat, run, 4);
        // `list_vault` and `forget_credential` answer without asking a card,
        // and so does a refused request.
        state
            .apply(&acted_event(
                EventKind::VaultAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "call": "call-2",
                    "answer": "The Vault holds no entry I may use.",
                }),
                5,
            ))
            .unwrap();
        assert_eq!(
            state.vault_answer(run, 1, "call-2"),
            Some("The Vault holds no entry I may use.")
        );
        assert_eq!(state.runs[&run].vault_request, None);
    }

    #[test]
    fn a_vault_update_is_authored_by_its_owner() {
        let (mut state, owner, _bot, _chat) = vault_state();
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        let before = state.vault_entry(entry).cloned().unwrap();
        let stranger = Id::new();
        let update = vault_updated(
            entry,
            owner,
            "Stolen key",
            "Never.",
            VaultBots::All,
            true,
            Some(Id::new()),
        );

        // The payload names the real owner, but the author is another User:
        // the record's author rule admits any User, so the projection decides.
        assert!(
            state
                .apply(&event(
                    EventKind::VaultUpdated,
                    Author::User(stranger),
                    update.clone(),
                    5,
                ))
                .is_err(),
            "a foreign author may not edit the owner's entry"
        );
        assert!(
            state
                .apply(&acted_event(
                    EventKind::VaultUpdated,
                    Author::User(stranger),
                    stranger,
                    update,
                    6,
                ))
                .is_err(),
            "a foreign User acting for themselves may not edit it either"
        );
        assert_eq!(
            state.vault_entry(entry).unwrap(),
            &before,
            "a refused update leaves the metadata and the cursor as they were"
        );
    }

    /// One edit of an entry as the record keeps it.
    ///
    /// A replacement names the sealed generation it activates; a metadata edit
    /// names none, so the wire omits the key.
    fn vault_updated(
        entry: Id,
        owner: Id,
        label: &str,
        hint: &str,
        bots: VaultBots,
        value_replaced: bool,
        sealed: Option<Id>,
    ) -> serde_json::Value {
        let mut data = serde_json::json!({
            "entry": entry,
            "owner": owner,
            "label": label,
            "hint": hint,
            "bots": bots,
            "value_replaced": value_replaced,
        });
        if let Some(sealed) = sealed {
            data["sealed"] = serde_json::json!(sealed);
        }
        data
    }

    #[test]
    fn a_vault_update_changes_what_the_user_reads_and_who_may_use_it() {
        let (mut state, owner, bot, _chat) = vault_state();
        let entry = Id::new();
        state
            .apply(&event(
                EventKind::VaultSaved,
                Author::User(owner),
                vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
                4,
            ))
            .unwrap();
        let other_bot = Id::new();
        let sealed = Id::new();
        state
            .apply(&event(
                EventKind::VaultUpdated,
                Author::User(owner),
                vault_updated(
                    entry,
                    owner,
                    "Production key",
                    "Use it for deploys.",
                    VaultBots::Chosen(vec![bot]),
                    true,
                    Some(sealed),
                ),
                5,
            ))
            .unwrap();

        let view = state.vault_entry(entry).expect("the edited entry");
        assert_eq!(view.label, "Production key");
        assert_eq!(view.hint, "Use it for deploys.");
        assert_eq!(view.bots, VaultBots::Chosen(vec![bot]));
        assert_eq!(view.kind, VaultKind::Secret, "the kind never changes");
        assert_eq!(view.name, "site-api-key", "the name never changes");
        assert_eq!(view.owner, owner);
        assert_eq!(
            view.sealed,
            Some(sealed),
            "a replacement selects the sealed generation it names"
        );
        assert_eq!(
            view.seq,
            Seq::from_i64(5).unwrap(),
            "the last change's cursor is what a client reads"
        );
        assert_eq!(
            state.usable_vault_entries(owner, bot).len(),
            1,
            "the new Bots decide the next action"
        );
        assert!(
            state.usable_vault_entries(owner, other_bot).is_empty(),
            "a Bot the edit no longer names may not use the entry"
        );

        // An update that names no entry, another User's entry, or an owner
        // that is no User is refused and changes nothing.
        let before = state.vault_entry(entry).cloned().unwrap();
        let stranger = Id::new();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(stranger),
                serde_json::json!({"display_name": "Eve", "is_admin": false}),
                6,
            ))
            .unwrap();
        for (data, seq) in [
            (
                vault_updated(
                    Id::new(),
                    owner,
                    "Nowhere",
                    "Nothing.",
                    VaultBots::All,
                    false,
                    None,
                ),
                7,
            ),
            (
                vault_updated(
                    entry,
                    stranger,
                    "Stolen",
                    "Never.",
                    VaultBots::All,
                    false,
                    None,
                ),
                8,
            ),
            (
                vault_updated(
                    entry,
                    Id::new(),
                    "Unknown",
                    "Nowhere.",
                    VaultBots::All,
                    false,
                    None,
                ),
                9,
            ),
        ] {
            assert!(
                state
                    .apply(&event(
                        EventKind::VaultUpdated,
                        Author::User(owner),
                        data,
                        seq,
                    ))
                    .is_err(),
                "a refused update leaves the projection as it was"
            );
        }
        assert_eq!(state.vault_entry(entry).unwrap(), &before);
    }

    /// Queues and starts one run of an existing Bot, returning the next seq.
    fn start_run(state: &mut State, bot: Id, owner: Id, chat: Id, run: Id, seq: i64) -> i64 {
        apply_run(
            state,
            EventKind::RunQueued,
            bot,
            owner,
            run_data(chat, bot, run),
            seq,
        );
        apply_run(
            state,
            EventKind::RunStarted,
            bot,
            owner,
            run_data(chat, bot, run),
            seq + 1,
        );
        seq + 2
    }

    /// Applies the Computer, Bot, and Chat a run needs, and records them.
    fn bot_chat_recorded(
        state: &mut State,
        record: &mut Vec<Event>,
        owner: Id,
        bot: Id,
        chat: Id,
        computer: Id,
    ) {
        let user = Author::User(owner);
        apply_recorded(
            state,
            record,
            event(
                EventKind::ComputerCreated,
                user,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
                1,
            ),
        );
        apply_recorded(
            state,
            record,
            event(
                EventKind::BotCreated,
                user,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                2,
            ),
        );
        apply_recorded(
            state,
            record,
            event(
                EventKind::ChatCreated,
                user,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                3,
            ),
        );
    }

    #[test]
    fn a_resumed_run_takes_a_later_approval_and_a_later_wait_when_it_replays() {
        let owner = Id::new();
        let (computer, bot, chat, run) = (Id::new(), Id::new(), Id::new(), Id::new());
        let mut record = Vec::new();
        let mut state = State::default();
        bot_chat_recorded(&mut state, &mut record, owner, bot, chat, computer);
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                4,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "reason": "control"}),
                6,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
                7,
            ),
        );
        let approval = Id::new();
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                owner,
                approval_requested(chat, bot, computer, owner, run, approval),
                8,
            ),
        );
        assert_eq!(
            state.runs[&run].status,
            RunStatus::Waiting,
            "a resumed run takes a later approval"
        );
        assert_eq!(state.runs[&run].approval, Some(approval));
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::ApprovalDecided,
                Author::User(owner),
                owner,
                approval_decided(run, approval, true, owner),
                9,
            ),
        );
        // A second wait later in the same run replays too.
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "reason": "control"}),
                10,
            ),
        );
        assert_eq!(state.runs[&run].status, RunStatus::Waiting);

        let mut replayed = State::default();
        for stored in &record {
            replayed.apply(stored).expect("the resumed run replays");
        }
        assert_eq!(replayed.runs[&run].status, RunStatus::Waiting);
        assert_eq!(
            replayed.runs[&run].waiting.as_ref().map(|wait| wait.reason),
            Some(RunWaitReason::Control)
        );
        assert_eq!(replayed.runs[&run].approval, None);
    }

    #[test]
    fn a_release_resumes_only_the_control_waits_of_its_own_screen() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let (other_computer, other_bot, other_chat) = (Id::new(), Id::new(), Id::new());
        let (first, second, third) = (Id::new(), Id::new(), Id::new());
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": other_computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/other",
                }),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": other_bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": other_computer,
                    "chat": other_chat,
                }),
                5,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
                6,
            ))
            .unwrap();
        let mut next = start_run(&mut state, bot, owner, chat, first, 7);
        apply_run(
            &mut state,
            EventKind::RunWaiting,
            bot,
            owner,
            serde_json::json!({"run": first, "reason": "control"}),
            next,
        );
        next = start_run(&mut state, bot, owner, chat, second, next + 1);
        let request = Id::new();
        apply_run(
            &mut state,
            EventKind::RunWaiting,
            bot,
            owner,
            serde_json::json!({
                "run": second,
                "reason": "takeover",
                "text": "Sign in.",
                "request": request,
            }),
            next,
        );
        next = start_run(&mut state, other_bot, owner, other_chat, third, next + 1);
        apply_run(
            &mut state,
            EventKind::RunWaiting,
            other_bot,
            owner,
            serde_json::json!({"run": third, "reason": "control"}),
            next,
        );

        // A release of one Bot's screen resumes only that screen's waits for
        // control: an unanswered takeover and another Computer's run stay.
        let waiting = state.runs_waiting_for_control(computer, bot);
        assert_eq!(
            waiting.iter().map(|run| run.id).collect::<Vec<_>>(),
            vec![first]
        );
        assert!(state.accepted_takeovers(computer, bot, owner).is_empty());
        assert_eq!(
            state
                .runs_waiting_for_control(other_computer, other_bot)
                .iter()
                .map(|run| run.id)
                .collect::<Vec<_>>(),
            vec![third]
        );
        assert!(
            state
                .runs_waiting_for_control(computer, other_bot)
                .is_empty(),
            "a Bot's run on another Computer is not on this screen"
        );
    }

    #[test]
    fn an_accepted_takeover_waits_for_the_claim_and_then_for_the_screen() {
        let owner = Id::new();
        let (computer, bot, chat, run) = (Id::new(), Id::new(), Id::new(), Id::new());
        let request = Id::new();
        let mut record = Vec::new();
        let mut state = State::default();
        bot_chat_recorded(&mut state, &mut record, owner, bot, chat, computer);
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                4,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ),
        );
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in to the bank, then tell me.",
                    "request": request,
                }),
                6,
            ),
        );
        // Accepting records the answer and keeps the request answerable.
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunWaiting,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in to the bank, then tell me.",
                    "answer": "take_control",
                    "request": request,
                }),
                7,
            ),
        );
        let wait = state.runs[&run].waiting.clone().unwrap();
        assert_eq!(wait.reason, RunWaitReason::Takeover);
        assert_eq!(wait.answer, Some(TakeoverAnswer::TakeControl));
        assert_eq!(wait.request, Some(request));
        assert_eq!(state.runs[&run].status, RunStatus::Waiting);
        assert_eq!(
            state
                .accepted_takeovers(computer, bot, owner)
                .iter()
                .map(|waiting| waiting.id)
                .collect::<Vec<_>>(),
            vec![run]
        );
        // The claim takes the screen: the request becomes a wait for control.
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunWaiting,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "answer": "take_control",
                    "request": request,
                }),
                8,
            ),
        );
        let wait = state.runs[&run].waiting.clone().unwrap();
        assert_eq!(wait.reason, RunWaitReason::Control);
        assert_eq!(wait.answer, Some(TakeoverAnswer::TakeControl));
        assert_eq!(state.runs[&run].status, RunStatus::Waiting);
        assert!(state.accepted_takeovers(computer, bot, owner).is_empty());
        assert_eq!(
            state
                .runs_waiting_for_control(computer, bot)
                .iter()
                .map(|waiting| waiting.id)
                .collect::<Vec<_>>(),
            vec![run]
        );
        // The release resumes the run as the accepted takeover it was.
        apply_recorded(
            &mut state,
            &mut record,
            acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "takeover_accepted",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
                9,
            ),
        );
        let view = &state.runs[&run];
        assert_eq!(view.status, RunStatus::Running);
        assert!(view.waiting.is_none());
        assert!(state.is_recovering(view));
        assert!(state.is_handoff_resume(run));
        assert!(state.runs_waiting_for_control(computer, bot).is_empty());
        // Every one of those events replays: a restart reads the same state.
        let mut replayed = State::default();
        for stored in &record {
            replayed.apply(stored).expect("the waits replay");
        }
        assert_eq!(replayed.runs[&run].status, RunStatus::Running);
        assert!(replayed.runs[&run].waiting.is_none());
        assert!(replayed.is_handoff_resume(run));
    }

    #[test]
    fn only_a_recorded_screenshot_of_the_built_in_tool_clears_the_handoff_guard() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                run_data(chat, bot, run),
                5,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "reason": "control"}),
                6,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
                7,
            ))
            .unwrap();
        assert!(state.is_handoff_resume(run));

        // A screenshot that only started does not clear the guard.
        let action = Id::new();
        let started = |action: Id, tool: &str, server: Option<Id>| {
            acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": tool,
                    "server": server,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                }),
                8,
            )
        };
        state.apply(&started(action, "screenshot", None)).unwrap();
        assert!(
            state.is_handoff_resume(run),
            "a started action is not an observation"
        );

        // A failed screenshot does not clear it, even beside a picture.
        let finished = |action: Id, tool: &str, status: &str, image: Option<&str>| {
            acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": tool,
                    "server": null,
                    "status": status,
                    "output": "",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": image,
                }),
                9,
            )
        };
        state
            .apply(&finished(action, "screenshot", "failed", Some("digest")))
            .unwrap();
        assert!(
            state.is_handoff_resume(run),
            "a failed screenshot is no observation"
        );

        // A screenshot of the built-in tool with its picture is the
        // observation, but the reply that made it is still running: the guard
        // lasts the whole step.
        assert!(
            !state.observed_after_handoff(run),
            "the failed screenshot is no observation either"
        );
        state
            .apply(&finished(action, "screenshot", "succeeded", Some("digest")))
            .unwrap();
        assert!(
            state.is_handoff_resume(run),
            "the observation does not end the step's guard"
        );
        assert!(
            state.observed_after_handoff(run),
            "the picture recorded after the resume is the observation"
        );
        state
            .apply(&acted_event(
                EventKind::RunStep,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
                10,
            ))
            .unwrap();
        assert!(
            !state.is_handoff_resume(run),
            "the completed step clears the guard"
        );
        assert!(
            !state.observed_after_handoff(run),
            "the step's own record clears the observation too"
        );
    }

    #[test]
    fn a_reply_recorded_before_the_handoff_is_the_one_the_resume_skips() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        for (seq, kind, data) in [
            (4, EventKind::RunQueued, run_data(chat, bot, run)),
            (5, EventKind::RunStarted, run_data(chat, bot, run)),
            (
                6,
                EventKind::RunReply,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}}],
                    "usage": null,
                }),
            ),
            (
                7,
                EventKind::RunWaiting,
                serde_json::json!({"run": run, "reason": "control"}),
            ),
            (
                8,
                EventKind::RunResumed,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
            ),
        ] {
            state
                .apply(&acted_event(kind, Author::Bot(bot), owner, data, seq))
                .unwrap();
        }
        assert!(
            state.is_pre_handoff_reply(run, 1),
            "the reply the run stood aside in was made before the handoff"
        );

        // The Model's next decision is made after the handoff: its reply is
        // not skipped wholesale, and the observation guard decides what it
        // may run.
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "content": null,
                    "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "b"}}],
                    "usage": null,
                }),
                9,
            ))
            .unwrap();
        assert!(!state.is_pre_handoff_reply(run, 2));
        // A run with no guard has no pre-handoff reply either.
        state
            .apply(&acted_event(
                EventKind::RunStep,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "step": 1, "tool_calls": 1, "skipped": []}),
                10,
            ))
            .unwrap();
        assert!(state.is_handoff_resume(run), "no observation yet");
    }

    #[test]
    fn a_skipped_approval_call_is_no_longer_resumable() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let approval = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        for (seq, kind, author, data) in [
            (
                4,
                EventKind::RunQueued,
                Author::Bot(bot),
                run_data(chat, bot, run),
            ),
            (
                5,
                EventKind::RunStarted,
                Author::Bot(bot),
                run_data(chat, bot, run),
            ),
            (
                6,
                EventKind::RunReply,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}}],
                    "usage": null,
                }),
            ),
            (
                7,
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                approval_requested(chat, bot, computer, owner, run, approval),
            ),
            (
                8,
                EventKind::ApprovalDecided,
                Author::User(owner),
                serde_json::json!({
                    "approval": approval,
                    "run": run,
                    "allow": true,
                    "lasting": false,
                    "user": owner,
                }),
            ),
        ] {
            state
                .apply(&acted_event(kind, author, owner, data, seq))
                .unwrap();
        }
        assert!(
            state.is_resumable(&state.runs[&run]),
            "the answer resumes it"
        );

        // The User took the screen before the approved call started: the wait
        // records the call as skipped, and the answer no longer selects the
        // approval path.
        state
            .apply(&acted_event(
                EventKind::RunWaiting,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "skipped": [{
                        "call": "call-1",
                        "text": "the screen was handed to the User, so it did not run",
                        "index": 0,
                    }],
                }),
                9,
            ))
            .unwrap();
        assert!(state.runs[&run].actions.is_empty());
        assert!(
            !state.is_resumable(&state.runs[&run]),
            "an answer the run stood aside under is consumed"
        );

        // The release resumes the run through the handoff: the wait's interim
        // list still keeps the answer consumed.
        state
            .apply(&acted_event(
                EventKind::RunResumed,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
                10,
            ))
            .unwrap();
        assert_eq!(state.runs[&run].status, RunStatus::Running);
        assert!(!state.is_resumable(&state.runs[&run]));

        // The step then completes with the skip in its own record: a later
        // start reads the answer as consumed from the step, not the wait.
        state
            .apply(&acted_event(
                EventKind::RunStep,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "tool_calls": 1,
                    "skipped": [{
                        "call": "call-1",
                        "text": "the screen was handed to the User, so it did not run",
                        "index": 0,
                    }],
                }),
                11,
            ))
            .unwrap();
        assert!(
            state.wait_skips.is_empty(),
            "the step replaced the interim list"
        );
        assert!(
            !state.is_resumable(&state.runs[&run]),
            "the completed step keeps the approval consumed"
        );

        // A new approval in the next step is still eligible: the consumed one
        // does not cover a decision the run makes after its step completed.
        let next_approval = Id::new();
        let next_action = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "content": null,
                    "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "b"}}],
                    "usage": null,
                }),
                12,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "approval": next_approval,
                    "run": run,
                    "bot": bot,
                    "computer": computer,
                    "chat": chat,
                    "acting": owner,
                    "action": next_action,
                    "index": 0,
                    "step": 2,
                    "call": "call-2",
                    "tool": "shell",
                    "arguments": {"command": "b"},
                    "summary": "shell: b",
                    "reason": "rule",
                    "rule": null,
                    "lasting_scope": null,
                    "undoable": "no",
                }),
                13,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ApprovalDecided,
                Author::User(owner),
                owner,
                approval_decided(run, next_approval, true, owner),
                14,
            ))
            .unwrap();
        assert!(
            state.is_resumable(&state.runs[&run]),
            "a genuinely new approval resumes the run"
        );
    }

    #[test]
    fn a_screenshot_without_a_picture_or_from_a_server_leaves_the_guard_on() {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = State::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        for (seq, kind, data) in [
            (4, EventKind::RunQueued, run_data(chat, bot, run)),
            (5, EventKind::RunStarted, run_data(chat, bot, run)),
            (
                6,
                EventKind::RunWaiting,
                serde_json::json!({"run": run, "reason": "control"}),
            ),
            (
                7,
                EventKind::RunResumed,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": AFTER_CONTROL_NOTE,
                }),
            ),
        ] {
            state
                .apply(&acted_event(kind, Author::Bot(bot), owner, data, seq))
                .unwrap();
        }
        let action = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "screenshot",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                }),
                8,
            ))
            .unwrap();
        // A succeeded screenshot whose picture never reached the record is no
        // observation.
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "screenshot",
                    "server": null,
                    "status": "succeeded",
                    "output": "",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": null,
                }),
                9,
            ))
            .unwrap();
        assert!(state.is_handoff_resume(run), "no picture, no observation");

        // A server's tool that shares the built-in name clears nothing.
        let server_action = Id::new();
        let server = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": server_action,
                    "tool": "screenshot",
                    "server": server,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                }),
                10,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": server_action,
                    "tool": "screenshot",
                    "server": server,
                    "status": "succeeded",
                    "output": "",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": "digest",
                }),
                11,
            ))
            .unwrap();
        assert!(
            state.is_handoff_resume(run),
            "only the built-in screenshot is an observation"
        );

        // A step that completed without one keeps the guard for the next step.
        state
            .apply(&acted_event(
                EventKind::RunStep,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "step": 1, "tool_calls": 2}),
                12,
            ))
            .unwrap();
        assert!(
            state.is_handoff_resume(run),
            "a step with no observation does not clear the guard"
        );

        // A later step's successful screenshot clears it once that step
        // completes.
        let observing = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "action": observing,
                    "tool": "screenshot",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                }),
                13,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "action": observing,
                    "tool": "screenshot",
                    "server": null,
                    "status": "succeeded",
                    "output": "",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": "digest",
                }),
                14,
            ))
            .unwrap();
        assert!(state.is_handoff_resume(run));
        state
            .apply(&acted_event(
                EventKind::RunStep,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "step": 2, "tool_calls": 1}),
                15,
            ))
            .unwrap();
        assert!(!state.is_handoff_resume(run));
    }
}
