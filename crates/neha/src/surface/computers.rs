use serde::{Deserialize, Serialize};
use ts_rs::TS;
use zeroize::Zeroize;

use crate::coding_conversation::{CodingAgentKind, CodingTurnStatus};
use crate::id::Id;
use crate::record::{ComputerSharing, ScreenGeometry};
use crate::time::Timestamp;

/// The parameters of `computer_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerCreate {
    /// The Computer's name for its owner.
    pub name: String,
    /// Who may use it.
    pub sharing: ComputerSharing,
}

/// The parameters of `computer_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerUpdate {
    /// The Computer to change.
    pub computer: Id,
    /// Who may use it now; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<ComputerSharing>,
    /// A Local Computer's working directory or an SSH Computer's default
    /// remote directory; absent leaves it unchanged.
    ///
    /// A Local Computer's change is applied by its daemon on the machine, so
    /// the Space refuses it while the Computer is offline.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "workspace")]
    pub working_dir: Option<String>,
    /// The Hosted Computer's desktop resolution after the change; absent
    /// changes only who may use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_geometry: Option<ScreenGeometry>,
    /// A Local Computer's new background-process limit (1–100); absent leaves
    /// it unchanged. Applied live by the Computer without a Record event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_background_processes: Option<u32>,
}

/// A credential a create, update, or probe command carries. The Record never
/// keeps it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum SshAuthInput {
    /// A private key, with an optional passphrase.
    PrivateKey {
        /// The private key in OpenSSH or PEM form.
        private_key: String,
        /// The passphrase that decrypts the key, when it is encrypted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        passphrase: Option<String>,
    },
    /// A password.
    Password {
        /// The password that signs in.
        password: String,
    },
}

// A credential must never reach a log through a derived form, so the Debug
// output names the variant and nothing it carries.
impl std::fmt::Debug for SshAuthInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let variant = match self {
            Self::PrivateKey { .. } => "PrivateKey",
            Self::Password { .. } => "Password",
        };
        write!(formatter, "{variant}(<redacted>)")
    }
}

impl Drop for SshAuthInput {
    fn drop(&mut self) {
        match self {
            Self::PrivateKey {
                private_key,
                passphrase,
            } => {
                private_key.zeroize();
                if let Some(passphrase) = passphrase {
                    passphrase.zeroize();
                }
            }
            Self::Password { password } => password.zeroize(),
        }
    }
}

/// The parameters of `computer_ssh_probe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerSshProbe {
    /// An existing SSH Computer to re-test; absent tests a new host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The host to dial.
    pub host: String,
    /// The TCP port to dial.
    pub port: u16,
    /// The account that signs in.
    pub username: String,
    /// The credential to test; absent stops after the host key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<SshAuthInput>,
    /// The host key fingerprint the caller confirmed; absent stops before
    /// credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key_fingerprint: Option<String>,
}

/// The parameters of `computer_ssh_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerSshCreate {
    /// The Computer's name for its owner.
    pub name: String,
    /// The host to dial.
    pub host: String,
    /// The TCP port to dial.
    pub port: u16,
    /// The account that signs in.
    pub username: String,
    /// The credential to store, sealed beside the Record.
    pub auth: SshAuthInput,
    /// The host key fingerprint the owner confirmed.
    pub host_key_fingerprint: String,
    /// The default remote directory; absent or empty uses the login directory.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "workspace")]
    pub working_dir: Option<String>,
    /// Who may use it.
    pub sharing: ComputerSharing,
    /// Whether the Space refuses every action that runs or writes there.
    #[serde(default)]
    pub read_only: bool,
}

/// The parameters of `computer_ssh_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerSshUpdate {
    /// The Computer to change.
    pub computer: Id,
    /// Its new name; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its new host; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Its new TCP port; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Its new sign-in account; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Its new credential; absent keeps the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<SshAuthInput>,
    /// Its new host key fingerprint; absent keeps the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key_fingerprint: Option<String>,
    /// Its new default remote directory; an empty value clears it.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "workspace")]
    pub working_dir: Option<String>,
    /// Who may use it now; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<ComputerSharing>,
    /// Whether every action that runs or writes there is refused; absent
    /// leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

/// The parameters of `background_process_list`.
///
/// The answer carries every running process the caller may see plus only the
/// newest few ended ones; a history consumer pages older ended rows with the
/// `before_started_at` and `before_session` cursor, and a single-session
/// lookup names `session`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessList {
    /// Only this Chat's or Group's processes, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat: Option<Id>,
    /// Only this Group Thread's processes, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// Only processes on this Computer, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
    /// Only the process with this session id, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session: Option<String>,
    /// Keyset cursor for older ended processes: return ended processes started
    /// strictly before this instant. `before_started_at` and `before_session`
    /// travel together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before_started_at: Option<Timestamp>,
    /// The session id that breaks a tie at `before_started_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before_session: Option<String>,
}

/// The parameters of `background_process_inspect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessInspect {
    /// The Computer that runs the session.
    pub computer: Id,
    /// The Computer's session id.
    pub session_id: String,
    /// The stream view, or the rendered terminal screen.
    #[serde(default)]
    pub view: BackgroundProcessView,
}

/// The parameters of `background_process_stop`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessStop {
    /// The Computer that runs the session.
    pub computer: Id,
    /// The Computer's session id.
    pub session_id: String,
}

/// The parameters of `deferred_wake_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct DeferredWakeList {
    /// The Conversation (Chat, Group, or Board) to inspect.
    pub chat: Id,
    /// The Thread inside `chat`, when inspecting one Group or Board Task Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
}

/// The parameters of `deferred_wake_cancel`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct DeferredWakeCancel {
    /// The Conversation (Chat, Group, or Board) whose pending wake is cancelled.
    pub chat: Id,
    /// The Thread inside `chat`, when cancelling a Thread-scoped wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// Only this Bot's wake when named; absent cancels every pending wake in
    /// `(chat, thread)` that the caller may cancel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<Id>,
}

/// One pending deferred self-wake shown in a Chat, Group Thread, or Task.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct DeferredWakeItem {
    /// The Bot that will wake up.
    pub bot: Id,
    /// The Conversation the wake belongs to.
    pub chat: Id,
    /// The Thread inside `chat`, when Thread-scoped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The User whose Run scheduled the wake.
    pub acting: Id,
    /// Why the Bot will wake up (short, scrubbed text).
    pub reason: String,
    /// When the wake is scheduled to fire.
    pub due_at: crate::time::Timestamp,
    /// When the wake was scheduled.
    pub created_at: crate::time::Timestamp,
    /// How many automatic wakes have already fired since the last human message.
    pub consecutive_wakes: u32,
    /// Maximum automatic wakes allowed between human messages.
    pub max_wakes: u32,
    /// Whether the caller may cancel this wake.
    pub can_cancel: bool,
}

/// The answer to `deferred_wake_list`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct DeferredWakeListResult {
    /// Active pending wakes for the requested Conversation or Thread.
    pub wakes: Vec<DeferredWakeItem>,
}

/// The answer to `deferred_wake_cancel`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct DeferredWakeCancelResult {
    /// How many pending wakes were cancelled.
    #[ts(type = "number")]
    pub cancelled: u64,
}

/// Whether one background process still runs or has ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "surface.ts")]
pub enum BackgroundProcessStatus {
    /// The process is running.
    #[default]
    Running,
    /// The process ended.
    Exited,
}

/// Which answer an inspection asks the Computer for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "surface.ts")]
pub enum BackgroundProcessView {
    /// The raw stdout and stderr streams.
    #[default]
    Stream,
    /// The rendered terminal screen.
    Screen,
    /// The natural-language conversation a recognized coding agent had.
    ///
    /// Only a process the Space recognizes as one of the six coding agents
    /// answers this view; the other processes have no conversation.
    Conversation,
}

/// One background process as the list reports it.
///
/// A process the caller may inspect carries its Conversation, label, command,
/// and working directory. A Computer's owner sees only the resource line for
/// another User's process: those fields are absent, never empty strings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessItem {
    /// The Computer's session id.
    pub session_id: String,
    /// The Computer that runs the session.
    pub computer: Id,
    /// The Bot whose access authorized it.
    pub bot: Id,
    /// The Bot's current name, from the Space's in-memory state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot_name: Option<String>,
    /// The name of the Group or Board the process belongs to, when the caller
    /// may inspect it. A 1:1 Chat has no separate name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation_name: Option<String>,
    /// Whether it still runs.
    pub status: BackgroundProcessStatus,
    /// When it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// Its exit code, when it ended normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Whether the caller may read the terminal.
    pub can_inspect: bool,
    /// Whether the caller may stop it.
    pub can_stop: bool,
    /// The Chat or Group it belongs to, when the caller may inspect it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat: Option<Id>,
    /// The Group Thread it belongs to, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The label its starter gave, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// The scrubbed command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// Its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// Whether it runs a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pty: Option<bool>,
    /// Whether a silence watch is armed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub watch_armed: Option<bool>,
    /// Whether the Space will wake the Conversation when the process exits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notify_on_exit: Option<bool>,
    /// The coding agent the command line drives, when the caller may inspect it.
    ///
    /// The Space recognizes the tool from the recorded command line, so the
    /// panel can offer the conversation view even before the agent's stream
    /// named its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_tool: Option<CodingAgentKind>,
    /// The agent's safe business session id, when the Space knows it.
    ///
    /// An explicit session flag in the command line fills it from the start;
    /// the agent's own stream fills it when the process ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_session_id: Option<String>,
    /// The Message whose Run started the process, when the caller may inspect it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin_message: Option<Id>,
    /// When the process was first observed to have exited, when the caller may
    /// inspect it and it has ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ended_at: Option<Timestamp>,
    /// Whether this coding process currently has a readable conversation
    /// (running, carrying a stored snapshot, or within the Computer's post-exit
    /// output retention window).
    ///
    /// Absent for non-coding processes, for resource-only rows shown to a
    /// Computer owner, and on older Spaces that do not project it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation_available: Option<bool>,
}

/// The list answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessListResult {
    /// The processes the caller may see: every running one plus the newest
    /// ended ones inside the requested window.
    pub sessions: Vec<BackgroundProcessItem>,
    /// Whether older ended processes exist beyond this window; a history
    /// consumer pages them with the `before_started_at`/`before_session`
    /// cursor.
    #[serde(default)]
    pub has_more_ended: bool,
    /// The Computer's current background-process limit, when the list was
    /// filtered to one Computer and its limit is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_background_limit: Option<u32>,
}

/// One rendered terminal screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessScreen {
    /// The screen's width in cells.
    pub columns: u16,
    /// The screen's height in rows.
    pub rows: u16,
    /// The zero-based row the cursor sits on.
    pub cursor_row: u16,
    /// The zero-based column the cursor sits on.
    pub cursor_col: u16,
    /// The rendered logical lines.
    pub content: String,
}

/// One raw stream page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessStream {
    /// The text the Computer answered.
    pub text: String,
    /// The first stdout byte this page starts at.
    pub stdout_cursor: u64,
    /// The first stdout byte the next read starts at.
    pub next_stdout_cursor: u64,
    /// Bytes the Computer dropped before this page.
    pub lost_bytes: u64,
    /// Whether the retained output ended here.
    pub at_end: bool,
}

/// The stop answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessStopResult {
    /// The Computer's session id.
    pub session_id: String,
    /// Whether the caller may treat it as stopping.
    pub stopped: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessConversationTurn {
    /// The Computer's session id that ran this turn.
    pub process_session_id: String,
    /// When the turn started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// When the turn ended, when it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ended_at: Option<Timestamp>,
    /// How the turn ended, or that it still runs.
    pub status: CodingTurnStatus,
    /// The process exit code, when it ended normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// The instruction the Bot sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prompt: Option<String>,
    /// The safe basename of an input file passed to the agent when no inline
    /// prompt text could be recovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prompt_source: Option<String>,
    /// The label this turn's own process was started with, when any.
    ///
    /// Each turn carries its own label instead of borrowing the opened
    /// target's title; absent on older Spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// The agent's reply paragraphs, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<String>,
    /// When each reply was recorded, aligned with `replies`; empty means
    /// every reply's time is unknown.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reply_times: Vec<Option<Timestamp>>,
    /// Whether the running turn objectively cannot show live replies yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live_replies_unavailable: bool,
    /// The concise failure or refused-action reason, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// One coding conversation, stitched across the turns that share a business
/// session id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessConversation {
    /// The agent that produced the conversation.
    pub tool: CodingAgentKind,
    /// The business session id the turns share, when the agent named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_session_id: Option<String>,
    /// The working directory the process ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// How the latest turn ended, or that it still runs.
    pub status: CodingTurnStatus,
    /// The command a person pastes to take the session over locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resume_cmd: Option<String>,
    /// Whether earlier content was trimmed by the ring or the snapshot budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The turns in start order.
    pub turns: Vec<BackgroundProcessConversationTurn>,
}

/// The inspect answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BackgroundProcessSnapshot {
    /// The Computer's session id.
    pub session_id: String,
    /// The Computer that runs it.
    pub computer: Id,
    /// The Bot whose access authorized it.
    pub bot: Id,
    /// Whether it still runs.
    pub status: BackgroundProcessStatus,
    /// Whether it runs a terminal.
    pub pty: bool,
    /// Whether the caller may stop it.
    pub can_stop: bool,
    /// The label its starter gave, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// The scrubbed command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// Its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// When it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// Its exit code, when it ended normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// The rendered screen, when the caller asked for it and the session has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screen: Option<BackgroundProcessScreen>,
    /// The raw stream page, when the caller asked for the streams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stream: Option<BackgroundProcessStream>,
    /// The coding conversation, when the caller asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation: Option<BackgroundProcessConversation>,
}
