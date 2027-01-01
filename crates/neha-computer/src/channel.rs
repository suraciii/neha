//! The wire protocol between a Space and a real Computer.
//!
//! One frame is one JSON object. A Space accepts every channel version in
//! [`MIN_CHANNEL_VERSION`]`..=`[`CHANNEL_VERSION`] on a working channel and
//! refuses every other version at handshake; both ends refuse a frame larger
//! than [`MAX_CHANNEL_FRAME_BYTES`]. A field that carries bytes holds them as
//! base64 in the URL-safe alphabet without padding (RFC 4648 §5), so a frame
//! stays plain JSON text.
//!
//! The Space sends [`HostFrame`] and the Computer sends [`DeviceFrame`]. An
//! action is a [`WireAction`], the wire spelling of [`Action`]; [`HostFrame`]
//! never carries the domain type, and [`ToolOutput`] and [`ActionStatus`] are
//! shared verbatim.

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::action::{Action, ActionStatus, ToolOutput};
use neha::coding_conversation::CodingAgentKind;
use neha::computer::{DesktopPowerState, DocumentOperation};
use neha::folder::PathStyle;
use neha::record::ScreenGeometry;

pub use neha::computer::{
    APPEND_FILE_CAPABILITY, AccessFrame, AppControlDriver, CHANNEL_VERSION,
    CODING_CONVERSATION_CAPABILITY, CODING_CONVERSATION_CHANNEL_VERSION,
    CODING_TRANSCRIPT_CAPABILITY, COMPUTER_MCP_CAPABILITY, ChannelCapabilities,
    ComputerMcpServerConfig, DOCUMENT_ENGINE_CAPABILITY, FILE_EDIT_WINDOW_CAPABILITY,
    MAINTENANCE_PROTOCOL_MIN_VERSION, MAX_BACKGROUND_PROCESSES_CAPABILITY,
    MAX_MAX_BACKGROUND_PROCESSES, MIN_CHANNEL_VERSION, MIN_MAX_BACKGROUND_PROCESSES,
    MIN_SPACE_CHANNEL_VERSION, McpContentBlock, McpServerInfo, McpServerState, McpToolInfo,
    McpToolResult, ProcessReadView, ProcessSignal, REMOTE_UPDATE_CAPABILITY, ReadIsolationReport,
    SyncedProcessSession, UpdateStage, WORKER_HAS_BROWSER_CAPABILITY,
    WORKER_HAS_LIBREOFFICE_CAPABILITY, WORKER_HAS_OFFICE_PYTHON_CAPABILITY,
    WORKER_HAS_SCREEN_CAPABILITY, WORKSPACE_MANAGEMENT_CAPABILITY, WatchReason, WirePicture,
};

const _: () = assert!(
    MIN_CHANNEL_VERSION <= MAINTENANCE_PROTOCOL_MIN_VERSION
        && MAINTENANCE_PROTOCOL_MIN_VERSION <= CHANNEL_VERSION
        && CODING_CONVERSATION_CHANNEL_VERSION <= CHANNEL_VERSION
);

/// Whether a cursor is at its default zero, so a frame omits it.
///
/// A screen read names no cursor; leaving the two zeros out keeps that frame
/// honest and its bytes small, and every reader defaults a missing cursor to
/// zero.
fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

/// Whether a wheel axis is at its default zero, so the frame omits it.
///
/// A single-axis wheel from before horizontal scrolling has no `dx` field, and
/// leaving the zero out keeps the old spelling exactly as it was.
fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

pub use neha::record::PlatformPermission;

/// The largest frame either end accepts, 64 MiB.
pub const MAX_CHANNEL_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// The largest text submission one control event may carry, in characters.
///
/// Text is typed one character per key event, so a huge paste would hold the
/// channel's input path for a long time. Keeping a submission short bounds the
/// work one event can cause while still allowing a pasted URL, code, or
/// verification code.
pub const MAX_CONTROL_TEXT_CHARS: usize = neha::computer::MAX_TYPE_CHARS;

/// The largest text submission one control event may carry, in UTF-8 bytes.
///
/// The byte bound keeps a submission of multi-byte characters small on the
/// wire; [`MAX_CONTROL_TEXT_CHARS`] bounds how many keys one event presses.
pub const MAX_CONTROL_TEXT_BYTES: usize = 8 * 1024;

/// The largest message one screen connection carries, 8 MiB.
///
/// A screen message is a piece of a compressed picture, never a File: a viewer
/// that falls behind gets more, smaller updates rather than one huge message.
pub const MAX_SCREEN_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Whether a screen input was decided from a generation the Computer left
/// behind.
///
/// The Space states the generation with the action; a Computer that never heard
/// one for the Bot cannot judge the action and does not refuse it. A mismatch
/// means the screen changed hands after the reply was decided, so its
/// coordinates are stale.
#[must_use]
pub fn screen_input_is_stale(known: Option<u64>, expected: Option<u64>) -> bool {
    match (expected, known) {
        (Some(expected), Some(known)) => known != expected,
        _ => false,
    }
}

/// The refusal a screen-input action reports when the screen changed hands
/// after the reply that asked for it was decided.
///
/// The Space gives it to an input whose generation the screen moved past, and
/// the Computer gives it to one that arrives after its own notice of the
/// change. The Bot reads it as the action's result, so it says what to do
/// next: the run looks at the screen again before any later input.
pub const SCREEN_CHANGED_WHILE_READY: &str = "the screen changed while this action was ready, so it did not run. Take a fresh screenshot, then decide again.";

/// Which part of the Computer protocol one channel serves.
///
/// A working channel carries every frame; an `update_only` maintenance
/// channel carries only heartbeats and update frames, so a Local Computer
/// that is too old to run work for this Space can still be updated by it. An
/// older daemon that never heard of this field treats the welcome as a full
/// channel, which is what every pre-v28 greeting meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    /// The normal working channel.
    Full,
    /// The permanent maintenance channel: heartbeats and update frames only.
    UpdateOnly,
}

/// Why the Space refused a Computer's channel version.
///
/// The Space sends [`HostFrame::HelloRejected`] only to a Computer that
/// speaks version 28 or newer; an older daemon could not decode the frame
/// and is closed with a readable WebSocket close instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelloRejectReason {
    /// The Computer's channel version is outside the Space's window.
    VersionMismatch,
    /// The Computer speaks a newer channel than this Space understands.
    SpaceOutdated,
}

/// A frame the Space sends to a Computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostFrame {
    /// Acknowledges the greeting.
    ///
    /// The Space sends it only after it accepted the Hello and registered the
    /// channel, so a daemon that receives it knows the connection is usable.
    ///
    /// A greeting answer for a Computer speaking version 27 or older carries
    /// no field and serializes as the bare `{"type":"welcome"}` those daemons
    /// already expect. Every newer field is optional and omitted when absent,
    /// so an older reader keeps decoding the answer unchanged.
    Welcome {
        /// Which part of the protocol this channel serves; absent means a
        /// full working channel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<ChannelMode>,
        /// The Space's application version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_version: Option<String>,
        /// The Space's build identifier, when the build carries one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_build_id: Option<String>,
        /// The newest channel version this Space speaks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_channel_version: Option<u32>,
        /// The oldest channel version this Space accepts on a working channel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_channel_version: Option<u32>,
        /// The channel version negotiated for this connection; absent from an
        /// older Space that only accepted a single version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        negotiated_channel_version: Option<u32>,
        /// Optional channel capabilities this Space understands.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
    },
    /// Refuses a Computer's channel version with structured details.
    ///
    /// Sent only to a Computer that speaks version 28 or newer, after which
    /// the Space closes the channel.
    HelloRejected {
        /// Why the Space refused the version.
        reason: HelloRejectReason,
        /// The Space's application version.
        space_version: String,
        /// The channel version this Space speaks.
        space_channel_version: u32,
        /// The oldest channel version this Space accepts on a working channel.
        min_channel_version: u32,
    },
    /// Requests a fresh observation of the machine's desktop permissions.
    QueryPermissions,
    /// Asks the Computer to show its native permission guide or open the
    /// permission settings for one permission, and answers with a normal
    /// Result frame naming `id`.
    PermissionRequest {
        /// The id the Space assigned this request.
        id: u64,
        /// The Space's permission kind, such as `accessibility` or
        /// `screen_recording`; the daemon maps it to the native spelling.
        permission: String,
        /// Whether to open the operating system's settings directly instead
        /// of showing the guided prompt.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        open_settings: bool,
    },
    /// Runs one tool action in the Bot's folder.
    Action {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose folder the action uses.
        bot: String,
        /// The action to run.
        action: WireAction,
        /// The Bot's locked single-component folder inside the Computer's
        /// Workspace; absent uses the Bot's identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_folder: Option<String>,
        /// The Local Computer working directory this request belongs to.
        ///
        /// A Run pins the root it started in, so changing the owner's working
        /// directory applies to later Runs and leaves an in-flight Run on the
        /// root it opened; absent names the Computer's active working
        /// directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// Whether this Local Computer also ensures the shared `shared/`
        /// folder exists, because more than one Bot uses the machine.
        ///
        /// A single-Bot machine stays clean and never receives it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ensure_shared: bool,
        /// The directory this run works in; absent means the Bot's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
        /// Whether `working_dir` came from the Bot's or Computer's
        /// configuration rather than a directory the User named for this Run.
        ///
        /// A Computer that speaks an older version ignores the field and fails
        /// on a missing folder as before. A Local Computer may fall back to the
        /// Bot's own folder when a configured folder no longer exists.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        working_dir_fallback: bool,
        /// The owner-granted write access this run carries.
        #[serde(default, skip_serializing_if = "AccessFrame::is_default")]
        access: AccessFrame,
        /// Environment entries the run adds to shell commands. A Space issues
        /// its short-lived Bot token here.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env: Vec<(String, String)>,
        /// File credentials the run adds to shell commands.
        ///
        /// Each pair is `(ENV_VAR_NAME, file_contents)`: the Computer writes
        /// the contents to a private file an action can read and sets that
        /// variable to the file's path. The file lives only for the action.
        /// A Space sends one for a multi-line Vault credential; a Computer
        /// that speaks an older version never receives it, and a frame a
        /// Space wrote before the field existed carries none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secret_files: Vec<(String, String)>,
        /// The W3C trace context of the step that asked for this action.
        /// Absent from an older Space; a newer Computer then starts a root.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        traceparent: Option<String>,
        /// The screen's control generation the reply that asked this action
        /// was decided from, for an action that changes a Bot's screen.
        ///
        /// The Space states it only for a screen-input action, and the Computer
        /// refuses the action when the screen moved to another generation
        /// before the action ran. It is absent for an action that does not
        /// touch the screen, and in a frame a Space wrote before the field
        /// existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen_generation: Option<u64>,
    },
    /// Reads a file's bytes from the machine (a File take).
    Read {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose folder the path uses.
        bot: String,
        /// The Bot's locked single-component folder inside the Workspace;
        /// absent uses the Bot's identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_folder: Option<String>,
        /// The Local Computer working directory this request belongs to;
        /// absent names the Computer's active working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// The path to read.
        path: String,
        /// The directory this run works in; absent means the Bot's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
        /// Whether `working_dir` came from configuration, so a missing folder
        /// falls back to the Bot's own folder on a Local Computer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        working_dir_fallback: bool,
        /// The owner-granted write access this run carries. A read that
        /// verifies a write from an interrupted run must see the same paths
        /// that write could reach, including a full-access Bot's own machine.
        #[serde(default, skip_serializing_if = "AccessFrame::is_default")]
        access: AccessFrame,
    },
    /// Writes a file's bytes on the machine (a File delivery).
    Write {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose folder the path uses.
        bot: String,
        /// The Bot's locked single-component folder inside the Workspace;
        /// absent uses the Bot's identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_folder: Option<String>,
        /// The Local Computer working directory this request belongs to;
        /// absent names the Computer's active working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// The path to write.
        path: String,
        /// The bytes, as URL-safe base64 without padding.
        bytes: String,
        /// The directory this run works in; absent means the Bot's folder.
        ///
        /// A relative delivery resolves inside this folder instead of the
        /// Bot's own folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
        /// Whether `working_dir` came from configuration, so a missing folder
        /// falls back to the Bot's own folder on a Local Computer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        working_dir_fallback: bool,
        /// The owner-granted write access this run carries. The Computer only
        /// uses the frame to open a full-access Bot's runtime without the
        /// fence's sandbox machinery; the run's `working_dir` (or the Bot's
        /// folder when absent) remains the base for a relative path.
        #[serde(default, skip_serializing_if = "AccessFrame::is_default")]
        access: AccessFrame,
    },
    /// Starts one managed process or PTY session.
    ///
    /// The session outlives this answer: its output is read by cursor with
    /// [`HostFrame::ProcessRead`], its input arrives with
    /// [`HostFrame::ProcessWrite`], and its whole process tree ends when the
    /// process exits, on [`HostFrame::ProcessStop`], when its Run ends with
    /// [`HostFrame::ProcessStopRun`], or when this channel closes. It runs
    /// under the same Workspace and access fence as `shell`.
    ProcessStart {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose folder and access the session uses.
        bot: String,
        /// The Bot's locked single-component folder inside the Workspace;
        /// absent uses the Bot's identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_folder: Option<String>,
        /// The Local Computer working directory this request belongs to;
        /// absent names the Computer's active working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// Whether this Local Computer also ensures the shared `shared/`
        /// folder exists, because more than one Bot uses the machine.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ensure_shared: bool,
        /// The Run that owns the session.
        run: String,
        /// The command line to run.
        command: String,
        /// Whether the session gets a pseudo-terminal instead of pipes.
        ///
        /// A terminal session combines stdout and stderr on one stream; a pipe
        /// session keeps them separate.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pty: bool,
        /// The directory this run works in; absent means the Bot's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
        /// Whether `working_dir` came from configuration, so a missing folder
        /// falls back to the Bot's own folder on a Local Computer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        working_dir_fallback: bool,
        /// Optional working directory requested for this process session,
        /// resolved within the Computer's authorized directories without
        /// widening grants.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// The owner-granted write access this run carries.
        #[serde(default, skip_serializing_if = "AccessFrame::is_default")]
        access: AccessFrame,
        /// Environment entries the session adds to its command.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env: Vec<(String, String)>,
        /// File credentials the session adds to its command, as an action's
        /// `secret_files` do.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secret_files: Vec<(String, String)>,
        /// How long the answer may wait for the first output, in milliseconds.
        #[serde(default)]
        wait_ms: u64,
        /// Whether this session outlives its Run and the channel that started
        /// it. A background session belongs to an `owner_key` instead of a
        /// Run, and is reachable only with that key.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background: bool,
        /// The deterministic ownership key a background session belongs to.
        ///
        /// The Space derives it from the Conversation, its Thread, and the
        /// acting User; a model cannot choose it. Absent on a Run-bound
        /// session and in a frame a Space wrote before the field existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
        /// A short human-readable label the Space's UI shows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// Whether the Space is woken when the session exits. Only a
        /// background session may ask for it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        notify_on_exit: bool,
        /// Arm a one-shot silence watch for this many seconds after the
        /// session's last substantive change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch_idle_secs: Option<u32>,
        /// The longest a one-shot watch may stay armed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch_max_secs: Option<u32>,
        /// The longest this background session may run, for a Hosted Computer
        /// whose runtime is billed by the second.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_ttl_secs: Option<u64>,
        /// How long a background session with no watch and no output may run
        /// before the Computer ends it, so a forgotten `npm run dev` cannot
        /// keep a Hosted Computer awake forever.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unwatched_idle_ttl_secs: Option<u64>,
    },
    /// Reads one session's output from two cursors.
    ProcessRead {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose session this is.
        bot: String,
        /// The Run that owns the session.
        run: String,
        /// The session the start answer named.
        session: String,
        /// The first stdout byte the caller has not seen.
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        stdout_cursor: u64,
        /// The first stderr byte the caller has not seen.
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        stderr_cursor: u64,
        /// How long the answer may wait for output or the session's end.
        #[serde(default)]
        wait_ms: u64,
        /// Whether to wait until the process exits (or `wait_ms` expires)
        /// instead of returning as soon as any output arrives.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait_for_exit: bool,
        /// The ownership key of a background session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
        /// Whether to answer the raw streams or the rendered screen.
        #[serde(default, skip_serializing_if = "ProcessReadView::is_stream")]
        view: ProcessReadView,
        /// Arm or re-arm a one-shot silence watch. Zero disarms it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch_idle_secs: Option<u32>,
        /// Optional upper bound for the re-armed silence watch, in seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch_max_secs: Option<u32>,
    },
    /// Reads a session without moving the Bot's shared cursor.
    ///
    /// A person watching a terminal sees the retained screen or stream, but
    /// their view never consumes bytes the Model has not read. The Computer
    /// answers from the start of its retained output for the stream view.
    ProcessPeek {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose session this is.
        bot: String,
        /// The session to read.
        session: String,
        /// The ownership key of a background session.
        owner_key: String,
        /// Whether to answer the rendered screen or the raw stream.
        #[serde(default, skip_serializing_if = "ProcessReadView::is_stream")]
        view: ProcessReadView,
    },
    /// Writes text, or one signal, into a session.
    ProcessWrite {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose session this is.
        bot: String,
        /// The Run that owns the session.
        run: String,
        /// The session to write to.
        session: String,
        /// The text to write, when this write delivers text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        /// The signal to deliver, when this write delivers one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<ProcessSignal>,
        /// The ownership key of a background session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
        /// Arm or re-arm a one-shot silence watch. Zero disarms it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch_idle_secs: Option<u32>,
        /// Optional upper bound for the re-armed silence watch, in seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch_max_secs: Option<u32>,
    },
    /// Stops one session and its whole process tree.
    ProcessStop {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose session this is.
        bot: String,
        /// The Run that owns the session.
        run: String,
        /// The session to stop.
        session: String,
        /// The first stdout byte the caller has not seen, so the stop can
        /// answer the output the session still held.
        #[serde(default)]
        stdout_cursor: u64,
        /// The first stderr byte the caller has not seen.
        #[serde(default)]
        stderr_cursor: u64,
        /// The ownership key of a background session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
    },
    /// Lists the sessions one Run owns on this Computer.
    ProcessList {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose sessions these are.
        bot: String,
        /// The Run whose sessions these are.
        run: String,
        /// The ownership key of background sessions to list alongside the
        /// Run's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
        /// Whether to list every background session this Computer holds for
        /// the Bot, whichever owner started it. A Space calibration sweep
        /// uses this to reconcile what the Computer really runs.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_all_background: bool,
    },
    /// Reads one historical slice of a coding agent's native transcript.
    ///
    /// Read-only and bounded: the Computer resolves only the agent's
    /// whitelisted transcript path under the Bot's effective HOME, refuses
    /// symlinks and oversized files, and returns only events inside
    /// `[started_at, ended_at]`. The answer is [`DeviceFrame::Result`] whose
    /// output text is a JSON [`neha::coding_transcript::CodingTranscriptSlice`].
    CodingTranscriptSlice {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose sandbox HOME and folder the request uses.
        bot: String,
        /// The Bot's locked single-component folder inside the Workspace;
        /// absent uses the Bot's identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_folder: Option<String>,
        /// The Local Computer working directory this request belongs to;
        /// absent names the Computer's active working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// The coding agent whose native transcript is read.
        tool: CodingAgentKind,
        /// The safe business session id to read.
        agent_session_id: String,
        /// The earliest event timestamp included in the slice.
        started_at: neha::time::Timestamp,
        /// The latest event timestamp included in the slice.
        ended_at: neha::time::Timestamp,
    },
    /// Ends background sessions without naming a request.
    ///
    /// The Space sends it from a cascade that is not an answer to a Run's
    /// tool call: a Bot deleted or moved, a grant narrowed, a member removed,
    /// a Board archived, or a Computer reset. A Computer that speaks an older
    /// version never receives it; the Space drops it instead of sending a
    /// frame that would end the channel.
    ProcessStopScope {
        /// The Bot whose sessions these are.
        bot: String,
        /// The owner whose background sessions end. Absent ends every
        /// background session of the Bot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
        /// One session to end. Absent ends every session the scope names.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    /// Ends every session one Run owns on this Computer.
    ///
    /// The Space sends it after the Run ended, so a session cannot outlive the
    /// Run that owns it. A Computer with no such session answers nothing.
    ProcessStopRun {
        /// The Bot whose sessions these are.
        bot: String,
        /// The Run whose sessions these are.
        run: String,
    },
    /// Asks this Computer to serve one Bot's screen to one viewer.
    ///
    /// The Computer answers on its own screen connection, not on this channel:
    /// the frame only names the session and the Bot whose desktop it serves.
    ScreenOpen {
        /// The Space's name for this viewer's session.
        session: String,
        /// The Bot whose screen the session shows.
        bot: String,
    },
    /// Ends one screen session.
    ScreenClose {
        /// The session to end.
        session: String,
    },
    /// Tells this Computer that a session holds, or no longer holds, the
    /// keyboard and mouse of the screen it shows.
    ///
    /// The Space is the authority on control. This Computer injects a viewer's
    /// input only for a session the Space named as controlled. A screen is
    /// held from the claim until the release or the end of the reconnect
    /// grace: while held, the screen belongs to its User, so a Bot's screen
    /// actions are refused and its desktop is kept up even after the viewer
    /// left.
    ControlMode {
        /// The Space's name for the viewer's session.
        session: String,
        /// The Bot whose screen the session shows.
        bot: String,
        /// Whether the session holds control.
        controlled: bool,
        /// Whether the screen is held for a User, including the reconnect
        /// grace after their viewer left. A screen with a live lease counts as
        /// activity: its desktop must not stop, and the Bot's screen actions
        /// stay paused.
        #[serde(default)]
        held: bool,
        /// How many control transitions the screen has had: the generation a
        /// screen-input action must name to run on it.
        ///
        /// Every claim, release, expiry, and move of the screen moves it; a
        /// resume of a run moves nothing, so the Space and the Computer judge
        /// an action by the same number. The Computer refuses a screen-input
        /// action whose generation differs from the last one stated, so a
        /// control change cannot land between the Space's check and the action.
        /// A frame a Space wrote before the field existed carries 0.
        #[serde(default)]
        generation: u64,
    },
    /// Restates the size of this Hosted Computer's Bot desktops.
    ///
    /// The Space states the resolution its Computer setting names when the
    /// channel reconnects, before the control notices that follow. Only a
    /// Worker-backed Hosted Computer has Bot desktops to resize; a Local daemon
    /// ignores the frame.
    ScreenGeometry {
        /// The desktop resolution tier.
        geometry: ScreenGeometry,
    },
    /// Asks this Hosted Computer to change the size of its Bot desktops.
    ///
    /// The Computer applies the tier and answers with
    /// [`DeviceFrame::ScreenGeometryApplied`] naming this request. The Space
    /// records the setting only after that acknowledgement succeeds, so a
    /// refused or unanswered change leaves the record and every screen's
    /// generation as they were. A Local daemon answers with an error.
    SetScreenGeometry {
        /// The id the Space assigned this request.
        id: u64,
        /// The desktop resolution tier.
        geometry: ScreenGeometry,
    },
    /// Asks this Computer to change its working directory.
    ///
    /// The Computer validates the path on the machine, creates it when its
    /// volume is reachable, persists it in the machine's pairing table, and
    /// answers with [`DeviceFrame::WorkspaceUpdated`] naming this request.
    /// The Space records the new directory only after that acknowledgement
    /// succeeds. A Hosted worker refuses the change.
    SetWorkspace {
        /// The id the Space assigned this request.
        id: u64,
        /// The normalized absolute directory the owner chose.
        workspace: String,
    },
    /// Asks this Local Computer to change its background-process limit.
    ///
    /// The Computer validates the range, refuses a Hosted Worker or a limit
    /// pinned by its launch option, persists the new value in the machine's
    /// pairing table, applies it live without stopping running processes, and
    /// answers with [`DeviceFrame::MaxBackgroundProcessesUpdated`] naming this
    /// request.
    SetMaxBackgroundProcesses {
        /// The id the Space assigned this request.
        id: u64,
        /// The new maximum number of running background processes.
        limit: usize,
    },
    /// Injects one input event a viewer sent while holding control.
    ///
    /// Only a controlled session's events reach this frame; the Space drops
    /// another viewer's input, so a Computer never has to tell them apart.
    Control {
        /// The session whose viewer sent the event.
        session: String,
        /// The Bot whose screen the session shows.
        bot: String,
        /// The event to inject.
        event: ControlEvent,
    },
    /// Lists the tools one Computer-local MCP server offers.
    ///
    /// Only the server's configured name crosses the channel: its command,
    /// arguments, working directory, and environment stay on the owner's
    /// machine.
    McpList {
        /// The id the Space assigned this request.
        id: u64,
        /// The configured server whose tools to list.
        server: String,
        /// Whether to bypass the daemon's cached tool list and probe the server
        /// live. Omitted when false so older daemons see the historical frame.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refresh: bool,
    },
    /// Calls one tool of a Computer-local MCP server.
    ///
    /// The call carries no environment, credential, or secret: a Computer
    /// MCP server runs with the machine's own state and the owner's explicit
    /// local configuration, never with a Space Vault credential.
    McpCall {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose call this is.
        bot: String,
        /// The configured server to call.
        server: String,
        /// The tool's original name in that server.
        tool: String,
        /// The arguments the server receives.
        arguments: serde_json::Value,
    },
    /// Reads the owner's Computer-local MCP server configuration.
    ///
    /// The owner reads it over the owner-only channel so Settings can edit it;
    /// the Space never records it and no other viewer sees it.
    McpConfigGet {
        /// The id the Space assigned this request.
        id: u64,
    },
    /// Replaces the owner's Computer-local MCP server configuration.
    ///
    /// The daemon validates the complete table, saves it atomically with
    /// owner-private permissions, and hot-reloads it. Every field travels, so
    /// a round trip keeps the working directory and timeout overrides an
    /// editing form does not change. The answer is
    /// [`DeviceFrame::McpConfig`]; a successful save is followed by
    /// [`DeviceFrame::McpInventoryUpdated`].
    McpConfigSet {
        /// The id the Space assigned this request.
        id: u64,
        /// The complete server table the owner chose.
        servers: Vec<ComputerMcpServerConfig>,
    },
    /// Asks the Computer to remove one empty Bot folder without recursion.
    ///
    /// The Space sends it after a Bot deletion commits. The daemon accepts
    /// only one safe single-component folder name directly inside the
    /// Computer's current Workspace and ignores a missing or non-empty folder
    /// instead of deleting anything else. The notice carries no id and asks
    /// for no answer.
    RemoveEmptyBotDir {
        /// The Bot's locked folder name inside the Workspace.
        workspace_dir: String,
    },
    /// Cancels an action or file transfer the Space stopped waiting for.
    ///
    /// The Computer drops the matching queued frame or ends the running action
    /// and sends no result for it. An unknown or already finished id is
    /// ignored.
    Cancel {
        /// The id the Space assigned the request to cancel.
        id: u64,
    },
    /// Asks this Computer to replace its own executable with a release the
    /// Space distributes (channel version 29 and newer).
    ///
    /// The Computer answers with [`DeviceFrame::UpdateProgress`] frames for the
    /// same `request_id` until it reports a terminal stage. It works on a
    /// full channel and on the `update_only` maintenance channel alike, so a
    /// Computer too old to carry work can still be updated by the Space. A
    /// Space sends it only to a Local Computer that reported it can update
    /// itself, never to a Hosted Worker. `manifest_path` is a same-origin
    /// relative path; the Computer refuses an absolute URL or a path that
    /// leaves the Space's origin.
    ApplyUpdate {
        /// The id the Space assigned this update; every progress frame names it.
        request_id: String,
        /// The release version the Space wants this Computer to run.
        target_version: String,
        /// The build the target release names, when it carries one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_build_id: Option<String>,
        /// The same-origin relative path of the manifest envelope.
        manifest_path: String,
        /// The artifact digest the Space pinned for this update, when it did.
        ///
        /// The Computer refuses a download whose digest differs from it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_sha256: Option<String>,
        /// A short-lived ticket the Desktop shell may use to download its own
        /// update through the Space, when this Computer is Desktop-managed.
        ///
        /// The daemon never uses it itself: it forwards the request to the
        /// Desktop shell, which is the only party that reads this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        desktop_feed_ticket: Option<String>,
        /// Whether the Desktop shell may install this update as soon as it is
        /// ready instead of stopping at `READY` and waiting for the owner.
        ///
        /// Only a Desktop-managed Computer that reported
        /// `desktop_remote_install` receives `true`; older daemons never see
        /// the key because `false` is omitted on the wire.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        install_when_ready: bool,
    },
    /// Keeps the connection alive.
    Ping,
}

impl HostFrame {
    /// Returns the request id a request frame carries.
    ///
    /// This covers an action, a file transfer, a managed process frame, and a
    /// Hosted screen-size change. A screen notice names nothing to answer, and
    /// an update names a string id of its own ([`HostFrame::ApplyUpdate`]).
    #[must_use]
    pub fn request_id(&self) -> Option<u64> {
        match self {
            Self::Action { id, .. }
            | Self::Read { id, .. }
            | Self::Write { id, .. }
            | Self::ProcessStart { id, .. }
            | Self::ProcessRead { id, .. }
            | Self::ProcessPeek { id, .. }
            | Self::ProcessWrite { id, .. }
            | Self::ProcessStop { id, .. }
            | Self::ProcessList { id, .. }
            | Self::CodingTranscriptSlice { id, .. }
            | Self::SetScreenGeometry { id, .. }
            | Self::SetWorkspace { id, .. }
            | Self::SetMaxBackgroundProcesses { id, .. }
            | Self::PermissionRequest { id, .. }
            | Self::McpList { id, .. }
            | Self::McpCall { id, .. }
            | Self::McpConfigGet { id }
            | Self::McpConfigSet { id, .. } => Some(*id),
            Self::Welcome { .. }
            | Self::HelloRejected { .. }
            | Self::QueryPermissions
            | Self::Cancel { .. }
            | Self::RemoveEmptyBotDir { .. }
            | Self::ProcessStopRun { .. }
            | Self::ProcessStopScope { .. }
            | Self::ScreenOpen { .. }
            | Self::ScreenClose { .. }
            | Self::ControlMode { .. }
            | Self::ScreenGeometry { .. }
            | Self::Control { .. }
            | Self::ApplyUpdate { .. }
            | Self::Ping => None,
        }
    }

    /// Returns the update request this frame carries, when it is an
    /// [`ApplyUpdate`](Self::ApplyUpdate).
    #[must_use]
    pub fn update_request_id(&self) -> Option<&str> {
        match self {
            Self::ApplyUpdate { request_id, .. } => Some(request_id),
            _ => None,
        }
    }
}

/// One keyboard or mouse event a viewer sends while holding control.
///
/// Coordinates are the display's own, not a picture's: a viewer maps its
/// canvas to the display before it sends the point, so the Computer injects
/// exactly the point it is told. The Space forwards these event by event and
/// never changes one.
///
/// Text is a first-class submission for a soft keyboard, an input method, or an
/// explicit paste. Its plaintext can hold a password or a one-time code, so it
/// is never printed by its `Debug` implementation: the manual implementation
/// below reports only its length.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ControlEvent {
    /// Moves the pointer to a point on the display.
    Pointer {
        /// The display's x coordinate.
        x: u16,
        /// The display's y coordinate.
        y: u16,
    },
    /// Presses or releases a pointer button.
    Button {
        /// Which button: 1 is the left one, 3 the right one.
        button: u8,
        /// Whether the button goes down.
        pressed: bool,
    },
    /// Turns the wheel.
    Wheel {
        /// How far up (negative) or down (positive).
        #[serde(default)]
        delta: i32,
        /// How far left (negative) or right (positive). Absent on a
        /// single-axis wheel from before horizontal scrolling.
        #[serde(default, skip_serializing_if = "is_zero_i32")]
        dx: i32,
    },
    /// Presses or releases a key named by its X keysym.
    Key {
        /// The keysym of the key.
        keysym: u32,
        /// Whether the key goes down.
        pressed: bool,
    },
    /// Submits a string of text as one event.
    ///
    /// A soft keyboard, an input method's committed text, or an explicit paste
    /// sends this instead of a key sequence. Newline and tab name Return and
    /// Tab, and every other character names itself.
    Text {
        /// The text to type.
        text: String,
    },
}

impl std::fmt::Debug for ControlEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pointer { x, y } => f
                .debug_struct("Pointer")
                .field("x", x)
                .field("y", y)
                .finish(),
            Self::Button { button, pressed } => f
                .debug_struct("Button")
                .field("button", button)
                .field("pressed", pressed)
                .finish(),
            Self::Wheel { delta, dx } => f
                .debug_struct("Wheel")
                .field("delta", delta)
                .field("dx", dx)
                .finish(),
            Self::Key { keysym, pressed } => f
                .debug_struct("Key")
                .field("keysym", keysym)
                .field("pressed", pressed)
                .finish(),
            // A text submission can hold a password or a one-time code. Only
            // its length is safe to show; the plaintext is never formatted.
            Self::Text { text } => f.debug_struct("Text").field("len", &text.len()).finish(),
        }
    }
}

impl Drop for ControlEvent {
    fn drop(&mut self) {
        // A text submission can carry a password or a one-time code. Zero the
        // plaintext when the event goes away instead of leaving it in the
        // allocator for a later read.
        if let Self::Text { text } = self {
            zeroize_text(text);
        }
    }
}

fn zeroize_text(text: &mut String) {
    text.zeroize();
}

/// The operating system a Computer runs, as its greeting names it.
///
/// The Space tells a viewer so its keyboard help and modifier bar name the
/// right keys. A greeting written before the field existed carries none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformOs {
    /// Linux.
    Linux,
    /// macOS.
    Macos,
    /// Windows.
    Windows,
}

/// A frame a Computer sends to the Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeviceFrame {
    /// Opens the channel and names this Computer and its workspace.
    Hello {
        /// The newest channel version this Computer speaks.
        version: u32,
        /// The oldest channel version this Local Computer can fall back to for
        /// an older Space; absent means only `version`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_version: Option<u32>,
        /// The Computer this connection serves.
        computer: String,
        /// The machine's workspace directory.
        workspace: String,
        /// Whether commands run under a sandbox.
        sandbox: bool,
        /// Whether the machine supports granted folders and a run directory.
        ///
        /// Absent in a greeting written before the capability was declared;
        /// the Space then derives it from `sandbox`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supports_grants: Option<bool>,
        /// Whether the machine supports a Bot's full access.
        ///
        /// Absent in a greeting written before the capability was declared;
        /// the Space then derives it from `sandbox`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supports_full_access: Option<bool>,
        /// Whether the machine supports a run's named working directory.
        ///
        /// Absent in an older greeting; the Space then derives it from
        /// `supports_grants`, which covered both capabilities before v10.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supports_cwd: Option<bool>,
        /// The path language folder and action paths use on this machine.
        ///
        /// Absent in a v9 greeting; the Space then uses POSIX.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_style: Option<PathStyle>,
        /// Whether this machine offers a screen backend. A missing declaration
        /// leaves the Space's deployment default in effect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supports_screen: Option<bool>,
        /// Whether a Local daemon accepts read-only screen sessions. Older v11
        /// daemons can capture a picture without implementing this stream.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_local_viewing: bool,
        /// Whether a Local viewer can explicitly take the keyboard and mouse.
        ///
        /// A Local Wayland screen is read-only unless its owner explicitly
        /// accepts unfenced control (`NEHA_WAYLAND_UNFENCED_CONTROL=1`), so
        /// this is false there by default.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_local_control: bool,
        /// Whether this channel accepts Local application-targeted actions.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_app_control: bool,
        /// Whether this Computer can inject [`ControlEvent::Text`].
        ///
        /// Absent in a greeting written before the capability was declared; the
        /// Space then sends no text event to it. False for a read-only Local
        /// screen. On Local Linux X11 the display's keyboard map covers its
        /// first two XKB levels: a character beyond them is refused as one
        /// unsupported event instead of being typed through a remapped key.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_text_input: bool,
        /// Whether this Computer accepts the horizontal axis of
        /// [`ControlEvent::Wheel`].
        ///
        /// Absent in a greeting written before the capability was declared; the
        /// Space then sends no horizontal wheel to it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_horizontal_wheel: bool,
        /// Whether this Computer accepts an `AppAction::Scroll` that names
        /// a target instead of numeric coordinates. Older daemons omit it;
        /// the Space then refuses target scrolls and sends coordinate scrolls.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_app_scroll_target: bool,
        /// The platform this Computer runs on.
        ///
        /// Absent in a greeting written before the field existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        os: Option<PlatformOs>,
        /// What this granted machine lets a Bot read and refuses, when it
        /// declares a read allowlist. A Local daemon runs natively and reports
        /// none. Boxed so the greeting does not enlarge every channel event
        /// that carries it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read_isolation: Option<Box<ReadIsolationReport>>,
        /// Desktop permissions observed at connection time.
        #[serde(default)]
        permissions: Vec<PlatformPermission>,
        /// The Space origin this daemon reaches, so the Space can give a Bot's
        /// shell commands that origin when the Computer is not on its machine.
        ///
        /// Absent in a greeting written before the field existed; the Space
        /// then uses its own listener origin.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
        /// A random generation for this one connection.
        ///
        /// Managed session ids embed it, so two connections of one Computer
        /// can never mint the same id, and the Space can discard everything a
        /// replaced connection left behind. Absent in a greeting written
        /// before the field existed; the Space then mints its own generation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<String>,
        /// Which native application-control driver this Computer offers.
        ///
        /// Absent in a greeting written before the driver was declared; the
        /// Space then reads only `supports_app_control`. A Local Computer
        /// reports `dsh-cua` for the verified DSH helper, `agent-desktop`
        /// for the legacy CLI fallback, and `none` when neither is usable.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app_control_driver: Option<AppControlDriver>,
        /// The Computer-local MCP servers this machine has configured, with
        /// only their names, state, and known tool count.
        ///
        /// Absent from a greeting written before the field existed; an older
        /// daemon carries none and the Space treats its machine as having no
        /// Computer MCP servers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mcp_servers: Vec<McpServerInfo>,
        /// Why this Computer's `mcp.json` was refused, when it was.
        ///
        /// The greeting reports an unusable configuration so the owner's
        /// Settings page shows the reason instead of an empty server list.
        /// Absent when the file loaded or the daemon is older.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mcp_error: Option<String>,
        /// The managed office Python interpreter the Desktop prepared under
        /// `~/.neha/runtime/office`, when one verified runtime is ready.
        ///
        /// Absent in a greeting written before the field existed, from a
        /// Hosted Worker, or from a machine without a ready runtime; the Space
        /// then tells its Bots nothing about managed office tools.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        office_python: Option<String>,
        /// The daemon's application version.
        ///
        /// Absent from a daemon that predates version 28; the Space then
        /// compares only the channel version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app_version: Option<String>,
        /// The build identifier the daemon was built with, when it has one.
        ///
        /// Absent from an older daemon or a local development build.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build_id: Option<String>,
        /// The target triple the daemon binary was built for.
        ///
        /// Absent from a daemon that predates version 28. A Local daemon
        /// reports its own triple; a Hosted Worker reports its container's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_triple: Option<String>,
        /// How this Local Computer can receive an update, when it can say.
        ///
        /// Absent from an older daemon and from a Hosted Worker, whose
        /// Supervisor owns its lifecycle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        update_capability: Option<neha::computer::ComputerUpdateCapability>,
        /// Optional channel capabilities this Computer supports.
        ///
        /// Absent from an older daemon; the Space then derives legacy
        /// capabilities from the negotiated channel version alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// The most background processes this Computer may run at once.
        ///
        /// Absent in a greeting written by an older daemon; readers then show
        /// no limit instead of guessing a default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_background_processes: Option<usize>,
        /// Whether that limit is pinned by the daemon's launch option or
        /// `NEHA_MAX_BACKGROUND_PROCESSES` instead of editable in Settings.
        ///
        /// Absent in a greeting written by an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_background_processes_pinned: Option<bool>,
        /// Whether this Desktop installs updates automatically when idle.
        ///
        /// Absent for a CLI Local Computer or an older Desktop that does not report it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        desktop_auto_install: Option<bool>,
        /// The device-local desktop power tiers this Desktop reported.
        ///
        /// Absent for a CLI Local Computer, a Hosted Worker, or an older
        /// Desktop that does not report them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        desktop_power: Option<DesktopPowerState>,
    },
    /// Replaces this channel's permission observations after a query.
    Permissions {
        /// The complete current list, including an empty list.
        permissions: Vec<PlatformPermission>,
        /// The Desktop's current device-local power tiers, when it reports them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        desktop_power: Option<DesktopPowerState>,
    },
    /// Returns the result of an action.
    Result {
        /// The id of the request this answers.
        id: u64,
        /// How the action ended.
        status: ActionStatus,
        /// What the action produced.
        output: ToolOutput,
        /// The picture a screenshot or image file read produced, carried by
        /// the same result.
        ///
        /// Only those two action kinds may carry one. The picture travels
        /// inside its result so the Space can never receive a succeeded action
        /// whose picture was dropped: a Computer that could not send the
        /// picture says the action failed instead.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picture: Option<WirePicture>,
        /// A bounded preview for the Space's window strip, when requested.
        ///
        /// This is a side channel for the User, never Model input. Absent from
        /// older daemons and from every non-preview result.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ui_preview: Option<neha::computer::WindowPreview>,
    },
    /// Returns the result of a document action with its rendered pictures.
    ///
    /// A render returns one bounded picture per selected page or worksheet
    /// tile; the conversion and recalculation operations return none and
    /// carry their file outcome in the output text.
    DocumentResult {
        /// The id of the request this answers.
        id: u64,
        /// How the action ended.
        status: ActionStatus,
        /// What the action produced.
        output: ToolOutput,
        /// The bounded pictures the action rendered, in page order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pictures: Vec<WirePicture>,
    },
    /// Returns the tools one Computer-local MCP server offers.
    McpTools {
        /// The id of the request this answers.
        id: u64,
        /// The configured server whose tools this lists.
        server: String,
        /// The tools the server listed; absent when listing failed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<Vec<McpToolInfo>>,
        /// Why the server could not list its tools; absent on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Returns the result of one Computer-local MCP tool call.
    McpResult {
        /// The id of the request this answers.
        id: u64,
        /// The content blocks the server returned.
        #[serde(default)]
        content: Vec<McpContentBlock>,
        /// Whether the server reported the call as a tool-level error.
        #[serde(default)]
        is_error: bool,
    },
    /// Answers [`HostFrame::McpConfigGet`] or [`HostFrame::McpConfigSet`].
    ///
    /// Carries the Computer's effective server configuration after the
    /// request, or the reason it could not be read or saved. The configuration
    /// never enters the Space's Record; it travels only over this owner-only
    /// channel.
    McpConfig {
        /// The id of the request this answers.
        id: u64,
        /// The effective configuration; empty when the configuration was
        /// refused.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        servers: Vec<ComputerMcpServerConfig>,
        /// Why the Computer refused to read or save the configuration; absent
        /// on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Pushes the refreshed Computer-local MCP inventory after a hot reload.
    ///
    /// Carries only names, state, and known tool counts — never a command,
    /// argument, working directory, or environment value. A Computer sends it
    /// after `HostFrame::McpConfigSet` replaces its configuration, so the
    /// Space updates `computer.mcp_servers` without a reconnect.
    McpInventoryUpdated {
        /// The configured servers and their current state.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        servers: Vec<McpServerInfo>,
        /// Why the Computer's configuration is unusable; absent when it loaded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Returns a file's bytes (a File take response).
    Bytes {
        /// The id of the request this answers.
        id: u64,
        /// The bytes, as URL-safe base64 without padding.
        bytes: String,
    },
    /// Refuses a request that produced no result.
    Failed {
        /// The id of the request this answers.
        id: u64,
        /// Why the request failed.
        message: String,
    },
    /// Reports that a screen session could not be served.
    ScreenFailed {
        /// The session that failed.
        session: String,
        /// Why it failed, in words a User can act on.
        reason: String,
    },
    /// Refuses one viewer input event without ending the screen session.
    ///
    /// The screen stays up and the viewer keeps control: the next event the
    /// screen can take still arrives. The Space shows the reason as a hint
    /// rather than treating the screen as gone.
    ControlRejected {
        /// The session whose event was refused.
        session: String,
        /// Why the event could not be injected.
        reason: String,
    },
    /// Reports that a screen session ended.
    ScreenStopped {
        /// The session that ended.
        session: String,
    },
    /// Answers [`HostFrame::SetScreenGeometry`].
    ///
    /// The Computer sends it only after applying the tier, so the Space can
    /// treat its absence as the change not having landed. `error` carries the
    /// reason when a running desktop could not be resized; it is a value-free
    /// sentence a User can act on.
    ScreenGeometryApplied {
        /// The id of the request this answers.
        id: u64,
        /// Why the Computer could not apply the size; absent on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Answers [`HostFrame::SetWorkspace`].
    ///
    /// The Computer sends it only after validating, creating, and persisting
    /// the directory, so the Space can treat its absence as the change not
    /// having landed. `error` carries the reason when the machine refused the
    /// change; it is a value-free sentence a User can act on.
    WorkspaceUpdated {
        /// The id of the request this answers.
        id: u64,
        /// The canonical directory the Computer now uses; absent on failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// Why the Computer could not change its working directory; absent on
        /// success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Answers [`HostFrame::SetMaxBackgroundProcesses`].
    ///
    /// The Computer sends it only after persisting and applying the new limit,
    /// so the Space can treat its absence as the change not having landed.
    /// `error` carries a value-free sentence a User can act on when refused.
    MaxBackgroundProcessesUpdated {
        /// The id of the request this answers.
        id: u64,
        /// The limit the Computer now applies; absent on failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        /// Why the Computer could not change its limit; absent on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Reports that one managed session's process ended on its own.
    ///
    /// The Space stops counting the session as active work at once instead of
    /// waiting for a read that may never come, which could otherwise keep a
    /// Worker awake for the rest of the Run. The withheld output window stays
    /// until the next read or the Run's end.
    ProcessEnded {
        /// The Bot whose session ended.
        bot: String,
        /// The Run that owned the session.
        run: String,
        /// The session that ended.
        session: String,
        /// The owner of a background session; absent for a Run-bound one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_key: Option<String>,
        /// The exit code, when the process exited normally.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// The name of the signal that ended the process, if one did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
        /// Why the Computer ended the session, when it was not the process
        /// itself: for example a Hosted Computer's lifetime limit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
        /// The session's last output, at most a read's worth, for the Space to
        /// scrub before it shows what the wake answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<String>,
    },
    /// Reports that a one-shot silence watch fired.
    ///
    /// The watch is spent: the Computer disarmed it before sending this frame,
    /// so a later write or read must arm a new one.
    ProcessWatchFired {
        /// The Bot whose session the watch belongs to.
        bot: String,
        /// The owner of the background session.
        owner_key: String,
        /// The session that went quiet.
        session: String,
        /// The watch's generation, so a late duplicate is ignored.
        watch_id: u64,
        /// Whether the session went quiet or the watch ran out of time.
        reason: WatchReason,
        /// The rendered screen or the raw tail, at most a read's worth, for
        /// the Space to scrub before it shows it to the Model.
        snapshot: String,
    },
    /// Lists the background sessions this Computer holds after a reconnect.
    ///
    /// A Computer sends it once, after the Space acknowledged its greeting and
    /// before it flushes any event a disconnected channel left buffered. It
    /// carries metadata and cursors only: an offline event or a whole screen
    /// would exceed the channel's byte budget.
    ProcessSync {
        /// Every background session the Computer still holds.
        sessions: Vec<SyncedProcessSession>,
    },
    /// Reports one stage of an update the Space asked for (channel version 29
    /// and newer).
    ///
    /// Every frame names the [`ApplyUpdate`](HostFrame::ApplyUpdate) request it
    /// belongs to. `Queued`, `WaitingForIdle`, `Downloading`, `Verifying`,
    /// `Installing`, and `Restarting` are transitional; `Succeeded`,
    /// `RolledBack`, and `Failed` are terminal and end the request. The
    /// Computer reports `Restarting` before it replaces itself, so the
    /// `Succeeded` or `RolledBack` frame arrives on the connection the new (or
    /// restored) executable opens, after its greeting is acknowledged.
    UpdateProgress {
        /// The id of the update request this progress belongs to.
        request_id: String,
        /// The stage the update has reached.
        stage: UpdateStage,
        /// How far a transfer or install has progressed, from 0 to 100, when
        /// the Computer can tell.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress_pct: Option<u8>,
        /// A short human-readable detail, such as the reason an update failed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Answers [`HostFrame::Ping`].
    Pong,
}

/// An action's wire spelling, one-to-one with [`Action`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAction {
    /// Runs a shell command in the Bot's folder (POSIX `sh` on Unix, PowerShell on Windows).
    Shell {
        /// The command line.
        command: String,
    },
    /// Reads a file.
    ReadFile {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
        /// Optional 1-based first line to return for text files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
        /// Optional maximum number of lines to return for text files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Writes a file.
    WriteFile {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
        /// The content.
        content: String,
    },
    /// Appends to a file, creating it if needed.
    AppendFile {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
        /// The content to append.
        content: String,
    },
    /// Edits an existing UTF-8 text file in place by replacing exact literal text.
    EditFile {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
        /// Non-empty literal text to replace.
        old_string: String,
        /// Replacement literal text; empty deletes the match.
        new_string: String,
        /// Replace all matches instead of requiring one unique match.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace_all: bool,
    },
    /// Lists a directory.
    ListFiles {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
    },
    /// Reads the Bot's screen, or touches it.
    Screen {
        /// What to do on the screen.
        command: crate::ScreenCommand,
    },
    /// Runs a script the Space delivered.
    ///
    /// A fenced Computer mounts the exact bytes read-only inside its sandbox
    /// and runs them; the script never lives in the Bot's folder.
    RunScript {
        /// The file name the script runs under: one path component.
        name: String,
        /// The script's bytes.
        content: String,
        /// The arguments passed after the script path.
        arguments: Vec<String>,
    },
    /// Renders, converts, or recalculates a document.
    Document {
        /// The document operation.
        operation: DocumentOperation,
    },
}

impl From<Action> for WireAction {
    fn from(action: Action) -> Self {
        match action {
            Action::Shell { command } => Self::Shell { command },
            Action::ReadFile {
                path,
                offset,
                limit,
            } => Self::ReadFile {
                path,
                offset,
                limit,
            },
            Action::WriteFile { path, content } => Self::WriteFile { path, content },
            Action::AppendFile { path, content } => Self::AppendFile { path, content },
            Action::EditFile {
                path,
                old_string,
                new_string,
                replace_all,
            } => Self::EditFile {
                path,
                old_string,
                new_string,
                replace_all,
            },
            Action::ListFiles { path } => Self::ListFiles { path },
            Action::Screen { command } => Self::Screen { command },
            Action::RunScript {
                name,
                content,
                arguments,
            } => Self::RunScript {
                name,
                content,
                arguments,
            },
            Action::Document { operation } => Self::Document { operation },
        }
    }
}

impl From<WireAction> for Action {
    fn from(action: WireAction) -> Self {
        match action {
            WireAction::Shell { command } => Self::Shell { command },
            WireAction::ReadFile {
                path,
                offset,
                limit,
            } => Self::ReadFile {
                path,
                offset,
                limit,
            },
            WireAction::WriteFile { path, content } => Self::WriteFile { path, content },
            WireAction::AppendFile { path, content } => Self::AppendFile { path, content },
            WireAction::EditFile {
                path,
                old_string,
                new_string,
                replace_all,
            } => Self::EditFile {
                path,
                old_string,
                new_string,
                replace_all,
            },
            WireAction::ListFiles { path } => Self::ListFiles { path },
            WireAction::Screen { command } => Self::Screen { command },
            WireAction::RunScript {
                name,
                content,
                arguments,
            } => Self::RunScript {
                name,
                content,
                arguments,
            },
            WireAction::Document { operation } => Self::Document { operation },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        AppControlDriver, CHANNEL_VERSION, ControlEvent, DeviceFrame, HostFrame, PlatformOs,
        ProcessReadView, ProcessSignal, SyncedProcessSession, UpdateStage, WatchReason, WireAction,
        WirePicture,
    };
    use crate::action::{Action, ActionStatus, ToolOutput};
    use neha::computer::{DesktopPowerState, DocumentOperation, WindowPreview};
    use neha::record::ScreenGeometry;

    fn output() -> ToolOutput {
        ToolOutput::full("done")
    }

    #[test]
    fn a_process_reply_omits_an_absent_conversation_and_round_trips_a_present_one() {
        let reply = neha::computer::ProcessReply {
            session: "session-1".to_owned(),
            stdout: neha::computer::Chunk::default(),
            stderr: neha::computer::Chunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            conversation: None,
            written: 0,
            note: None,
            watch_id: None,
        };
        let value = serde_json::to_value(&reply).unwrap();
        assert!(value.get("conversation").is_none());
        assert_eq!(
            serde_json::from_value::<neha::computer::ProcessReply>(value).unwrap(),
            reply
        );

        let at: neha::time::Timestamp = "2026-12-30T12:00:00Z".parse().unwrap();
        let conversation = neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-1".to_owned()),
            prompt: Some("fix it".to_owned()),
            replies: vec!["done".to_owned()],
            reply_times: vec![Some(at)],
            live_replies_unavailable: true,
            status: neha::coding_conversation::CodingTurnStatus::Running,
            error: None,
            truncated: false,
            ..Default::default()
        };
        let reply = neha::computer::ProcessReply {
            conversation: Some(conversation),
            ..reply
        };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["conversation"]["agent_session_id"], "session-1");
        assert_eq!(
            value["conversation"]["reply_times"],
            serde_json::json!([at])
        );
        assert_eq!(value["conversation"]["live_replies_unavailable"], true);
        assert_eq!(
            serde_json::from_value::<neha::computer::ProcessReply>(value).unwrap(),
            reply
        );
    }

    #[test]
    fn coding_transcript_slice_request_and_reply_round_trip() {
        let started_at: neha::time::Timestamp = "2026-12-30T12:00:00Z".parse().unwrap();
        let ended_at: neha::time::Timestamp = "2026-12-30T12:01:00Z".parse().unwrap();
        let request = HostFrame::CodingTranscriptSlice {
            id: 51,
            bot: "bot-1".to_owned(),
            bot_folder: Some("Scout".to_owned()),
            workspace: Some("/home/me/.neha/local".to_owned()),
            tool: neha::coding_conversation::CodingAgentKind::Claude,
            agent_session_id: "claude-session-1".to_owned(),
            started_at,
            ended_at,
        };
        assert_eq!(request.request_id(), Some(51));
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["type"], "coding_transcript_slice");
        assert_eq!(value["tool"], "claude");
        assert_eq!(value["started_at"], "2026-12-30T12:00:00Z");
        assert_eq!(serde_json::from_value::<HostFrame>(value).unwrap(), request);

        let minimal = json!({
            "type": "coding_transcript_slice",
            "id": 52,
            "bot": "bot-1",
            "tool": "agy",
            "agent_session_id": "agy-session-1",
            "started_at": "2026-12-30T12:00:00Z",
            "ended_at": "2026-12-30T12:01:00Z",
        });
        match serde_json::from_value::<HostFrame>(minimal).unwrap() {
            HostFrame::CodingTranscriptSlice {
                id,
                bot_folder,
                workspace,
                tool,
                ..
            } => {
                assert_eq!(id, 52);
                assert_eq!(bot_folder, None);
                assert_eq!(workspace, None);
                assert_eq!(tool, neha::coding_conversation::CodingAgentKind::Agy);
            }
            other => panic!("expected a coding transcript frame, got {other:?}"),
        }

        let reply = neha::coding_transcript::CodingTranscriptSlice {
            agent_session_id: "claude-session-1".to_owned(),
            readable: true,
            prompt: Some("Fix the parser.".to_owned()),
            replies: vec!["Parser fixed.".to_owned()],
            reply_times: vec![Some(started_at)],
            entered_session: true,
            no_turn_recorded: false,
            status: Some(neha::coding_conversation::CodingTurnStatus::Completed),
            error: None,
            truncated: false,
        };
        let wire = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            serde_json::from_str::<neha::coding_transcript::CodingTranscriptSlice>(&wire).unwrap(),
            reply
        );
        let absent = serde_json::json!({
            "agent_session_id": "claude-session-1",
            "readable": false,
        });
        let decoded: neha::coding_transcript::CodingTranscriptSlice =
            serde_json::from_value(absent).unwrap();
        assert!(!decoded.readable);
        assert!(!decoded.entered_session);
        assert!(!decoded.no_turn_recorded);
        assert!(decoded.prompt.is_none());
        assert!(decoded.reply_times.is_empty());
    }

    #[test]
    fn a_document_action_and_multi_picture_result_round_trip() {
        let action = WireAction::Document {
            operation: DocumentOperation::Render {
                input: "report.docx".to_owned(),
                pages: Some(vec![1, 3]),
                sheet: None,
                range: None,
                dpi: Some(144),
            },
        };
        let value = serde_json::to_value(&action).unwrap();
        assert_eq!(value["kind"], "document");
        assert_eq!(serde_json::from_value::<WireAction>(value).unwrap(), action);

        let picture = WirePicture {
            media_type: "image/jpeg".to_owned(),
            bytes: "AAEC/w".to_owned(),
            width: 1280,
            height: 800,
            display_width: 1280,
            display_height: 800,
        };
        let frame = DeviceFrame::DocumentResult {
            id: 3,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(
                "Rendered 2 image(s) of report.docx (3 total) at 144 DPI using libreoffice.",
            ),
            pictures: vec![picture.clone(), picture],
        };
        let value = serde_json::to_value(&frame).unwrap();
        assert_eq!(value["type"], "document_result");
        assert_eq!(value["pictures"].as_array().unwrap().len(), 2);
        assert_eq!(serde_json::from_value::<DeviceFrame>(value).unwrap(), frame);
    }

    #[test]
    fn workspace_frames_round_trip_and_name_their_request() {
        let request = HostFrame::SetWorkspace {
            id: 31,
            workspace: "/home/me/.neha/local".to_owned(),
        };
        assert_eq!(request.request_id(), Some(31));
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            wire,
            json!({ "type": "set_workspace", "id": 31, "workspace": "/home/me/.neha/local" })
        );
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), request);

        let updated = DeviceFrame::WorkspaceUpdated {
            id: 31,
            workspace: Some("/home/me/.neha/local".to_owned()),
            error: None,
        };
        let wire = serde_json::to_value(&updated).unwrap();
        assert_eq!(
            wire,
            json!({ "type": "workspace_updated", "id": 31, "workspace": "/home/me/.neha/local" })
        );
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            updated
        );

        let refused = DeviceFrame::WorkspaceUpdated {
            id: 31,
            workspace: None,
            error: Some("the working directory cannot be a root directory".to_owned()),
        };
        let wire = serde_json::to_value(&refused).unwrap();
        assert_eq!(
            wire,
            json!({
                "type": "workspace_updated",
                "id": 31,
                "error": "the working directory cannot be a root directory",
            })
        );
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            refused
        );
    }

    #[test]
    fn background_limit_frames_round_trip_and_old_greetings_omit_the_limit() {
        let request = HostFrame::SetMaxBackgroundProcesses { id: 51, limit: 25 };
        assert_eq!(request.request_id(), Some(51));
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            wire,
            json!({ "type": "set_max_background_processes", "id": 51, "limit": 25 })
        );
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), request);

        let updated = DeviceFrame::MaxBackgroundProcessesUpdated {
            id: 51,
            limit: Some(25),
            error: None,
        };
        let wire = serde_json::to_value(&updated).unwrap();
        assert_eq!(
            wire,
            json!({ "type": "max_background_processes_updated", "id": 51, "limit": 25 })
        );
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            updated
        );

        let refused = DeviceFrame::MaxBackgroundProcessesUpdated {
            id: 51,
            limit: None,
            error: Some("this Computer's background process limit is pinned".to_owned()),
        };
        let wire = serde_json::to_value(&refused).unwrap();
        assert_eq!(
            wire,
            json!({
                "type": "max_background_processes_updated",
                "id": 51,
                "error": "this Computer's background process limit is pinned",
            })
        );
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            refused
        );

        let greeting = DeviceFrame::Hello {
            version: CHANNEL_VERSION,
            min_version: None,
            computer: "computer-1".to_owned(),
            workspace: "/home/me/.neha/workspace".to_owned(),
            sandbox: false,
            supports_grants: Some(true),
            supports_full_access: Some(true),
            supports_cwd: Some(true),
            path_style: None,
            supports_screen: Some(true),
            supports_local_viewing: false,
            supports_local_control: false,
            supports_app_control: false,
            supports_text_input: false,
            supports_horizontal_wheel: true,
            supports_app_scroll_target: true,
            os: Some(PlatformOs::Linux),
            permissions: vec![],
            read_isolation: None,
            origin: None,
            connection: None,
            app_control_driver: Some(AppControlDriver::None),
            mcp_servers: vec![],
            mcp_error: None,
            office_python: None,
            app_version: None,
            build_id: None,
            target_triple: None,
            update_capability: None,
            capabilities: vec![neha::computer::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()],
            max_background_processes: Some(25),
            max_background_processes_pinned: Some(false),
            desktop_auto_install: Some(true),
            desktop_power: Some(DesktopPowerState {
                keep_awake: true,
                prevent_auto_lock: false,
            }),
        };
        let wire = serde_json::to_value(&greeting).unwrap();
        assert_eq!(wire["max_background_processes"], 25);
        assert_eq!(wire["max_background_processes_pinned"], false);
        assert_eq!(wire["desktop_auto_install"], true);
        assert_eq!(wire["desktop_power"]["keep_awake"], true);
        assert_eq!(wire["desktop_power"]["prevent_auto_lock"], false);
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            greeting
        );
        for value in [true, false] {
            let mut other = greeting.clone();
            if let DeviceFrame::Hello {
                desktop_auto_install,
                ..
            } = &mut other
            {
                *desktop_auto_install = Some(value);
            }
            let wire = serde_json::to_value(&other).unwrap();
            assert_eq!(wire["desktop_auto_install"], value);
            assert_eq!(serde_json::from_value::<DeviceFrame>(wire).unwrap(), other);
        }

        let mut absent = greeting.clone();
        if let DeviceFrame::Hello {
            max_background_processes,
            max_background_processes_pinned,
            desktop_auto_install,
            desktop_power,
            ..
        } = &mut absent
        {
            *max_background_processes = None;
            *max_background_processes_pinned = None;
            *desktop_auto_install = None;
            *desktop_power = None;
        }
        let wire = serde_json::to_value(&absent).unwrap();
        assert!(wire.get("max_background_processes").is_none(), "{wire}");
        assert!(
            wire.get("max_background_processes_pinned").is_none(),
            "{wire}"
        );
        assert!(wire.get("desktop_auto_install").is_none(), "{wire}");
        assert!(wire.get("desktop_power").is_none(), "{wire}");

        // A greeting from an older daemon omits these fields and still decodes.
        let old: DeviceFrame = serde_json::from_value(json!({
            "type": "hello",
            "version": 30,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
            "permissions": [],
        }))
        .unwrap();
        let DeviceFrame::Hello {
            max_background_processes,
            max_background_processes_pinned,
            desktop_auto_install,
            desktop_power,
            ..
        } = old
        else {
            panic!("an old greeting decodes as a Hello");
        };
        assert_eq!(max_background_processes, None);
        assert_eq!(max_background_processes_pinned, None);
        assert_eq!(desktop_auto_install, None);
        assert_eq!(desktop_power, None);
    }

    #[test]
    fn a_version_twenty_five_frame_carries_the_bot_folder_and_shared_request() {
        let action = HostFrame::Action {
            id: 41,
            bot: "bot-1".to_owned(),
            bot_folder: Some("英语备课".to_owned()),
            ensure_shared: true,
            action: WireAction::Shell {
                command: "pwd".to_owned(),
            },
            working_dir: None,
            working_dir_fallback: false,
            access: super::AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
            workspace: Some("/home/me/.neha/local".to_owned()),
        };
        let wire = serde_json::to_value(&action).unwrap();
        assert_eq!(wire["bot_folder"], "英语备课");
        assert_eq!(wire["ensure_shared"], true);
        assert_eq!(wire["workspace"], "/home/me/.neha/local");
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), action);

        let read = HostFrame::Read {
            id: 42,
            bot: "bot-1".to_owned(),
            bot_folder: Some("Neha".to_owned()),
            path: "notes.txt".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: super::AccessFrame::default(),

            workspace: None,
        };
        let wire = serde_json::to_value(&read).unwrap();
        assert_eq!(wire["bot_folder"], "Neha");
        assert!(
            wire.get("ensure_shared").is_none(),
            "a Read carries no ensure_shared: {wire}"
        );
        assert!(
            wire.get("workspace").is_none(),
            "an absent Workspace is omitted: {wire}"
        );
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), read);

        let write = HostFrame::Write {
            id: 43,
            bot: "bot-1".to_owned(),
            bot_folder: Some("Neha".to_owned()),
            path: "notes.txt".to_owned(),
            bytes: "aGVsbG8".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: super::AccessFrame::default(),

            workspace: None,
        };
        let wire = serde_json::to_value(&write).unwrap();
        assert_eq!(wire["bot_folder"], "Neha");
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), write);

        let start = HostFrame::ProcessStart {
            id: 44,
            bot: "bot-1".to_owned(),
            bot_folder: Some("Neha".to_owned()),
            ensure_shared: true,
            run: "run-1".to_owned(),
            command: "pwd".to_owned(),
            pty: false,
            working_dir: None,
            working_dir_fallback: false,
            cwd: None,
            access: super::AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms: 0,
            background: false,
            owner_key: None,
            label: None,
            notify_on_exit: false,
            watch_idle_secs: None,
            watch_max_secs: None,
            max_ttl_secs: None,
            unwatched_idle_ttl_secs: None,
            workspace: Some("/home/me/.neha/local".to_owned()),
        };
        let wire = serde_json::to_value(&start).unwrap();
        assert_eq!(wire["bot_folder"], "Neha");
        assert_eq!(wire["ensure_shared"], true);
        assert_eq!(wire["workspace"], "/home/me/.neha/local");
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), start);

        // A version 24 Space omits both optional fields; the daemon reads the
        // defaults and keeps the Bot identifier as its folder.
        let old: HostFrame = serde_json::from_value(json!({
            "type": "action",
            "id": 45,
            "bot": "01890a5d-ac96-774b-bcce-b302099a8057",
            "action": { "kind": "shell", "command": "pwd" },
        }))
        .unwrap();
        let HostFrame::Action {
            bot_folder,
            ensure_shared,
            workspace,
            ..
        } = old
        else {
            panic!("an old action frame decodes as an action");
        };
        assert!(bot_folder.is_none());
        assert!(!ensure_shared);
        assert!(workspace.is_none());
    }

    #[test]
    fn control_text_redacts_its_plaintext_in_debug() {
        let text = "correct-horse-battery-staple";
        let event = ControlEvent::Text {
            text: text.to_owned(),
        };
        let debug = format!("{event:?}");
        assert!(!debug.contains("correct-horse"), "{debug}");
        assert!(!debug.contains("battery"), "{debug}");
        assert!(debug.contains("Text"), "{debug}");
        assert!(debug.contains("len"), "{debug}");
        let frame = HostFrame::Control {
            session: "session-1".to_owned(),
            bot: "bot-1".to_owned(),
            event,
        };
        let debug = format!("{frame:?}");
        assert!(!debug.contains("correct-horse"), "{debug}");
    }

    #[test]
    #[allow(unsafe_code)]
    fn dropped_control_text_zeroizes_its_plaintext() {
        let mut text = String::from("vault-secret-text");
        let pointer = text.as_ptr();
        let capacity = text.capacity();
        super::zeroize_text(&mut text);
        assert!(text.is_empty());
        // The allocation is still owned by `text`; zeroize cleared its length
        // and every byte up to its capacity.
        let bytes = unsafe { std::slice::from_raw_parts(pointer, capacity) };
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "the plaintext bytes are cleared: {bytes:?}"
        );

        // The wire spelling and equality are unchanged by the Drop guard.
        let event = ControlEvent::Text {
            text: "你好".to_owned(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json, json!({ "kind": "text", "text": "你好" }));
        assert_eq!(serde_json::from_value::<ControlEvent>(json).unwrap(), event);
        let moved = event;
        assert!(matches!(moved, ControlEvent::Text { .. }));
    }

    #[test]
    fn text_and_two_axis_wheel_round_trip_as_their_pinned_json() {
        let text = ControlEvent::Text {
            text: "你好, world 👋".to_owned(),
        };
        let json = json!({ "kind": "text", "text": "你好, world 👋" });
        assert_eq!(serde_json::to_value(&text).unwrap(), json);
        assert_eq!(serde_json::from_value::<ControlEvent>(json).unwrap(), text);

        // A single-axis wheel keeps its old spelling: no `dx` field.
        let vertical = ControlEvent::Wheel { delta: -3, dx: 0 };
        let json = json!({ "kind": "wheel", "delta": -3 });
        assert_eq!(serde_json::to_value(&vertical).unwrap(), json);
        assert_eq!(
            serde_json::from_value::<ControlEvent>(json).unwrap(),
            vertical
        );

        let horizontal = ControlEvent::Wheel { delta: 0, dx: 2 };
        let json = json!({ "kind": "wheel", "delta": 0, "dx": 2 });
        assert_eq!(serde_json::to_value(&horizontal).unwrap(), json);
        assert_eq!(
            serde_json::from_value::<ControlEvent>(json).unwrap(),
            horizontal
        );
        // Both axes default to zero when an older sender omits them.
        assert_eq!(
            serde_json::from_value::<ControlEvent>(json!({ "kind": "wheel", "dx": 2 })).unwrap(),
            ControlEvent::Wheel { delta: 0, dx: 2 }
        );
        assert_eq!(
            serde_json::from_value::<ControlEvent>(json!({ "kind": "wheel" })).unwrap(),
            ControlEvent::Wheel { delta: 0, dx: 0 }
        );
    }

    #[test]
    fn secret_screen_commands_redact_their_text_in_debug() {
        let hosted = crate::ScreenCommand::TypeSecret {
            text: "super-secret-password".into(),
        };
        let local = crate::ScreenCommand::AppTypeSecret {
            target: "w1:r2".to_owned(),
            text: "another-secret-otp".into(),
            authorized_app_id: None,
        };
        assert!(!format!("{hosted:?}").contains("super-secret-password"));
        assert!(!format!("{local:?}").contains("another-secret-otp"));
        assert!(hosted.is_input());
        assert!(!hosted.is_app());
        assert!(local.is_input());
        assert!(local.is_app());
    }

    #[test]
    fn a_horizontal_scroll_axis_is_optional_on_the_wire() {
        let vertical: crate::ScreenCommand = serde_json::from_value(json!({
            "kind": "pointer",
            "pointer": {"kind": "scroll", "x": 3, "y": 4, "delta": -2}
        }))
        .expect("an old vertical scroll still decodes");
        assert_eq!(
            vertical,
            crate::ScreenCommand::Pointer {
                pointer: crate::Pointer::Scroll {
                    x: 3,
                    y: 4,
                    delta: -2,
                    dx: 0
                }
            }
        );
        let wire = serde_json::to_value(&vertical).expect("a vertical scroll serializes");
        assert!(
            wire["pointer"].get("dx").is_none(),
            "an old peer sees its exact wire shape: {wire}"
        );
        let horizontal = crate::ScreenCommand::Pointer {
            pointer: crate::Pointer::Scroll {
                x: 3,
                y: 4,
                delta: 0,
                dx: 3,
            },
        };
        assert!(horizontal.has_horizontal_scroll());
        assert!(!vertical.has_horizontal_scroll());
        let wire = serde_json::to_value(&horizontal).expect("a horizontal scroll serializes");
        assert_eq!(wire["pointer"]["dx"], 3);
        let parsed: crate::ScreenCommand =
            serde_json::from_value(wire).expect("a horizontal scroll decodes");
        assert_eq!(parsed, horizontal);
    }

    #[test]
    fn browser_commands_redact_secret_text_and_report_their_kind() {
        use neha::computer::{BrowserAction, ScreenCommand};

        let secret = ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e2".to_owned(),
                text: "top-secret-value".into(),
                allow_http: false,
                expected_origin: None,
            },
        };
        let debug = format!("{secret:?}");
        assert!(!debug.contains("top-secret-value"), "{debug}");
        assert!(debug.contains("FillSecret"), "{debug}");
        let wire = serde_json::to_value(&secret).expect("a secret fill serializes");
        assert!(
            wire["action"].get("allow_http").is_none()
                && wire["action"].get("expected_origin").is_none(),
            "an HTTPS fill keeps the N-1 wire shape: {wire}"
        );
        let legacy: ScreenCommand = serde_json::from_value(serde_json::json!({
            "kind": "browser_act",
            "action": {
                "kind": "fill_secret",
                "target": "@e2",
                "text": "top-secret-value"
            }
        }))
        .expect("a legacy frame decodes");
        let ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret { allow_http, .. },
        } = legacy
        else {
            panic!("the legacy frame stayed a browser secret fill");
        };
        assert!(!allow_http, "a legacy frame stays fail-closed on HTTP");
        assert!(secret.is_browser());
        assert!(secret.is_input());
        assert!(!secret.has_horizontal_scroll());
        assert!(
            ScreenCommand::BrowserSnapshot { query: None }.is_browser()
                && !ScreenCommand::BrowserSnapshot { query: None }.is_input()
        );
        assert!(
            ScreenCommand::BrowserNavigate {
                url: "https://example.com".to_owned()
            }
            .is_input()
        );
    }

    #[test]
    fn every_host_frame_round_trips_as_its_pinned_json() {
        let cases = [
            (
                HostFrame::Welcome {
                    mode: None,
                    space_version: None,
                    space_build_id: None,
                    space_channel_version: None,
                    min_channel_version: None,
                    negotiated_channel_version: None,
                    capabilities: Vec::new(),
                },
                json!({"type": "welcome"}),
            ),
            (
                HostFrame::QueryPermissions,
                json!({"type": "query_permissions"}),
            ),
            (
                HostFrame::Cancel { id: 19 },
                json!({"type": "cancel", "id": 19}),
            ),
            (
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 7,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::Shell {
                        command: "pwd".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 7,
                    "bot": "bot-1",
                    "action": { "kind": "shell", "command": "pwd" },
                }),
            ),
            (
                // Version 13: a multi-line credential travels as a file the
                // Computer writes 0600 for the action.
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 17,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::Shell {
                        command: "cat \"$SSH_KEY_FILE\"".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: vec![(
                        "SSH_KEY_FILE".to_owned(),
                        "-----BEGIN OPENSSH PRIVATE KEY-----\n".to_owned(),
                    )],
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 17,
                    "bot": "bot-1",
                    "action": { "kind": "shell", "command": "cat \"$SSH_KEY_FILE\"" },
                    "secret_files": [["SSH_KEY_FILE", "-----BEGIN OPENSSH PRIVATE KEY-----\n"]],
                }),
            ),
            (
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 8,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::ReadFile {
                        path: "notes.txt".to_owned(),
                        offset: None,
                        limit: None,
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 8,
                    "bot": "bot-1",
                    "action": { "kind": "read_file", "path": "notes.txt" },
                }),
            ),
            (
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 9,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::WriteFile {
                        path: "notes.txt".to_owned(),
                        content: "hello".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 9,
                    "bot": "bot-1",
                    "action": { "kind": "write_file", "path": "notes.txt", "content": "hello" },
                }),
            ),
            (
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 10,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::ListFiles {
                        path: ".".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 10,
                    "bot": "bot-1",
                    "action": { "kind": "list_files", "path": "." },
                }),
            ),
            (
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 15,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::RunScript {
                        name: "summarize.sh".to_owned(),
                        content: "#!/bin/sh\n".to_owned(),
                        arguments: vec!["one".to_owned(), "two words".to_owned()],
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 15,
                    "bot": "bot-1",
                    "action": {
                        "kind": "run_script",
                        "name": "summarize.sh",
                        "content": "#!/bin/sh\n",
                        "arguments": ["one", "two words"],
                    },
                }),
            ),
            (
                // A screen-input action names the generation its reply was
                // decided from, so the Computer can refuse a stale one.
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 16,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::Screen {
                        command: crate::ScreenCommand::Pointer {
                            pointer: crate::Pointer::Click {
                                x: 10,
                                y: 20,
                                button: 1,
                                count: 1,
                            },
                        },
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: Some(3),

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 16,
                    "bot": "bot-1",
                    "action": {
                        "kind": "screen",
                        "command": {
                            "kind": "pointer",
                            "pointer": {
                                "kind": "click",
                                "x": 10,
                                "y": 20,
                                "button": 1,
                                "count": 1,
                            },
                        },
                    },
                    "screen_generation": 3,
                }),
            ),
            (
                HostFrame::Read {
                    id: 11,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    path: "/home/me/report.pdf".to_owned(),
                    working_dir: None,
                    working_dir_fallback: false,
                    access: super::AccessFrame::default(),

                    workspace: None,
                },
                json!({
                    "type": "read",
                    "id": 11,
                    "bot": "bot-1",
                    "path": "/home/me/report.pdf",
                }),
            ),
            (
                HostFrame::Read {
                    id: 13,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    path: "/home/me/.config/neha/session".to_owned(),
                    working_dir: None,
                    working_dir_fallback: false,
                    access: super::AccessFrame {
                        current_grants: None,
                        current_read_grants: None,
                        full_access: true,
                        write_roots: Vec::new(),
                        read_roots: Vec::new(),
                    },

                    workspace: None,
                },
                json!({
                    "type": "read",
                    "id": 13,
                    "bot": "bot-1",
                    "path": "/home/me/.config/neha/session",
                    "access": { "full_access": true, "write_roots": [], "read_roots": [] },
                }),
            ),
            (
                HostFrame::Write {
                    id: 12,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    path: "out/report.bin".to_owned(),
                    bytes: "aGVsbG8".to_owned(),
                    working_dir: None,
                    working_dir_fallback: false,
                    access: super::AccessFrame::default(),

                    workspace: None,
                },
                json!({
                    "type": "write",
                    "id": 12,
                    "bot": "bot-1",
                    "path": "out/report.bin",
                    "bytes": "aGVsbG8",
                }),
            ),
            (
                HostFrame::Write {
                    id: 14,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    path: "out/report.bin".to_owned(),
                    bytes: "aGVsbG8".to_owned(),
                    working_dir: None,
                    working_dir_fallback: false,
                    access: super::AccessFrame {
                        current_grants: None,
                        current_read_grants: None,
                        full_access: false,
                        write_roots: vec!["/data/shared".to_owned()],
                        read_roots: Vec::new(),
                    },

                    workspace: None,
                },
                json!({
                    "type": "write",
                    "id": 14,
                    "bot": "bot-1",
                    "path": "out/report.bin",
                    "bytes": "aGVsbG8",
                    "access": { "full_access": false, "write_roots": ["/data/shared"], "read_roots": [] },
                }),
            ),
            (
                HostFrame::ScreenOpen {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                },
                json!({ "type": "screen_open", "session": "session-1", "bot": "bot-1" }),
            ),
            (
                HostFrame::ScreenClose {
                    session: "session-1".to_owned(),
                },
                json!({ "type": "screen_close", "session": "session-1" }),
            ),
            (
                HostFrame::ScreenGeometry {
                    geometry: ScreenGeometry::Standard,
                },
                json!({ "type": "screen_geometry", "geometry": "standard" }),
            ),
            (
                HostFrame::ScreenGeometry {
                    geometry: ScreenGeometry::Hd,
                },
                json!({ "type": "screen_geometry", "geometry": "hd" }),
            ),
            (
                HostFrame::SetScreenGeometry {
                    id: 21,
                    geometry: ScreenGeometry::Hd,
                },
                json!({ "type": "set_screen_geometry", "id": 21, "geometry": "hd" }),
            ),
            (
                HostFrame::ControlMode {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    controlled: true,
                    held: true,
                    generation: 0,
                },
                json!({
                    "type": "control_mode",
                    "session": "session-1",
                    "bot": "bot-1",
                    "controlled": true,
                    "held": true,
                    "generation": 0,
                }),
            ),
            (
                HostFrame::ControlMode {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    controlled: false,
                    held: true,
                    generation: 0,
                },
                json!({
                    "type": "control_mode",
                    "session": "session-1",
                    "bot": "bot-1",
                    "controlled": false,
                    "held": true,
                    "generation": 0,
                }),
            ),
            (
                // A frame written before the lease field decodes as not held.
                serde_json::from_value::<HostFrame>(json!({
                    "type": "control_mode",
                    "session": "session-1",
                    "bot": "bot-1",
                    "controlled": false,
                }))
                .unwrap(),
                json!({
                    "type": "control_mode",
                    "session": "session-1",
                    "bot": "bot-1",
                    "controlled": false,
                    "held": false,
                    "generation": 0,
                }),
            ),
            (
                HostFrame::ControlMode {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    controlled: false,
                    held: false,
                    generation: 0,
                },
                json!({
                    "type": "control_mode",
                    "session": "session-1",
                    "bot": "bot-1",
                    "controlled": false,
                    "held": false,
                    "generation": 0,
                }),
            ),
            (
                HostFrame::Control {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    event: ControlEvent::Pointer { x: 100, y: 50 },
                },
                json!({
                    "type": "control",
                    "session": "session-1",
                    "bot": "bot-1",
                    "event": { "kind": "pointer", "x": 100, "y": 50 },
                }),
            ),
            (
                HostFrame::Control {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    event: ControlEvent::Button {
                        button: 1,
                        pressed: true,
                    },
                },
                json!({
                    "type": "control",
                    "session": "session-1",
                    "bot": "bot-1",
                    "event": { "kind": "button", "button": 1, "pressed": true },
                }),
            ),
            (
                HostFrame::Control {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    event: ControlEvent::Wheel { delta: -3, dx: 0 },
                },
                json!({
                    "type": "control",
                    "session": "session-1",
                    "bot": "bot-1",
                    "event": { "kind": "wheel", "delta": -3 },
                }),
            ),
            (
                HostFrame::Control {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    event: ControlEvent::Wheel { delta: 1, dx: -2 },
                },
                json!({
                    "type": "control",
                    "session": "session-1",
                    "bot": "bot-1",
                    "event": { "kind": "wheel", "delta": 1, "dx": -2 },
                }),
            ),
            (
                HostFrame::Control {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    event: ControlEvent::Text {
                        text: "你好, world 👋".to_owned(),
                    },
                },
                json!({
                    "type": "control",
                    "session": "session-1",
                    "bot": "bot-1",
                    "event": { "kind": "text", "text": "你好, world 👋" },
                }),
            ),
            (
                HostFrame::Control {
                    session: "session-1".to_owned(),
                    bot: "bot-1".to_owned(),
                    event: ControlEvent::Key {
                        keysym: 0x48,
                        pressed: true,
                    },
                },
                json!({
                    "type": "control",
                    "session": "session-1",
                    "bot": "bot-1",
                    "event": { "kind": "key", "keysym": 72, "pressed": true },
                }),
            ),
            (
                HostFrame::Action {
                    working_dir_fallback: false,
                    id: 21,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    action: WireAction::Screen {
                        command: crate::ScreenCommand::Pointer {
                            pointer: crate::Pointer::Click {
                                x: 100,
                                y: 50,
                                button: 1,
                                count: 1,
                            },
                        },
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,

                    workspace: None,
                },
                json!({
                    "type": "action",
                    "id": 21,
                    "bot": "bot-1",
                    "action": {
                        "kind": "screen",
                        "command": {
                            "kind": "pointer",
                            "pointer": { "kind": "click", "x": 100, "y": 50, "button": 1, "count": 1 },
                        },
                    },
                }),
            ),
            (
                HostFrame::ProcessStart {
                    working_dir_fallback: false,
                    id: 31,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    run: "run-1".to_owned(),
                    command: "npm run dev".to_owned(),
                    pty: true,
                    working_dir: Some("/data/app".to_owned()),
                    cwd: Some("worktrees/feat".to_owned()),
                    access: super::AccessFrame::default(),
                    env: vec![("TERM".to_owned(), "xterm-256color".to_owned())],
                    secret_files: Vec::new(),
                    wait_ms: 250,
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch_idle_secs: None,
                    watch_max_secs: None,
                    max_ttl_secs: None,
                    unwatched_idle_ttl_secs: None,

                    workspace: None,
                },
                json!({
                    "type": "process_start",
                    "id": 31,
                    "bot": "bot-1",
                    "run": "run-1",
                    "command": "npm run dev",
                    "pty": true,
                    "working_dir": "/data/app",
                    "cwd": "worktrees/feat",
                    "env": [["TERM", "xterm-256color"]],
                    "wait_ms": 250,
                }),
            ),
            (
                // Version 18: a background session that outlives its Run,
                // carries a label and an ownership key, and arms a watch.
                HostFrame::ProcessStart {
                    working_dir_fallback: false,
                    id: 37,
                    bot: "bot-1".to_owned(),
                    bot_folder: None,
                    ensure_shared: false,
                    run: "run-1".to_owned(),
                    command: "codex exec build the app".to_owned(),
                    pty: true,
                    working_dir: None,
                    cwd: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    wait_ms: 0,
                    background: true,
                    owner_key: Some("owner-1".to_owned()),
                    label: Some("Codex build".to_owned()),
                    notify_on_exit: true,
                    watch_idle_secs: Some(30),
                    watch_max_secs: Some(600),
                    max_ttl_secs: Some(7200),
                    unwatched_idle_ttl_secs: Some(1800),

                    workspace: None,
                },
                json!({
                    "type": "process_start",
                    "id": 37,
                    "bot": "bot-1",
                    "run": "run-1",
                    "command": "codex exec build the app",
                    "pty": true,
                    "wait_ms": 0,
                    "background": true,
                    "owner_key": "owner-1",
                    "label": "Codex build",
                    "notify_on_exit": true,
                    "watch_idle_secs": 30,
                    "watch_max_secs": 600,
                    "max_ttl_secs": 7200,
                    "unwatched_idle_ttl_secs": 1800,
                }),
            ),
            (
                HostFrame::ProcessRead {
                    id: 32,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    stdout_cursor: 40,
                    stderr_cursor: 0,
                    wait_ms: 1000,
                    wait_for_exit: true,
                    owner_key: None,
                    view: ProcessReadView::Stream,
                    watch_idle_secs: None,
                    watch_max_secs: None,
                },
                json!({
                    "type": "process_read",
                    "id": 32,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "stdout_cursor": 40,
                    "wait_ms": 1000,
                    "wait_for_exit": true,
                }),
            ),
            (
                HostFrame::ProcessPeek {
                    id: 33,
                    bot: "bot-1".to_owned(),
                    session: "session-1".to_owned(),
                    owner_key: "owner-1".to_owned(),
                    view: ProcessReadView::Screen,
                },
                json!({
                    "type": "process_peek",
                    "id": 33,
                    "bot": "bot-1",
                    "session": "session-1",
                    "owner_key": "owner-1",
                    "view": "screen",
                }),
            ),
            (
                HostFrame::ProcessPeek {
                    id: 39,
                    bot: "bot-1".to_owned(),
                    session: "session-1".to_owned(),
                    owner_key: "owner-1".to_owned(),
                    view: ProcessReadView::Conversation,
                },
                json!({
                    "type": "process_peek",
                    "id": 39,
                    "bot": "bot-1",
                    "session": "session-1",
                    "owner_key": "owner-1",
                    "view": "conversation",
                }),
            ),
            (
                // Version 18: a rendered screen read names the owner and
                // re-arms a watch instead of naming cursors.
                HostFrame::ProcessRead {
                    id: 38,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    stdout_cursor: 0,
                    stderr_cursor: 0,
                    wait_ms: 0,
                    wait_for_exit: false,
                    owner_key: Some("owner-1".to_owned()),
                    view: ProcessReadView::Screen,
                    watch_idle_secs: Some(20),
                    watch_max_secs: None,
                },
                json!({
                    "type": "process_read",
                    "id": 38,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "wait_ms": 0,
                    "owner_key": "owner-1",
                    "view": "screen",
                    "watch_idle_secs": 20,
                }),
            ),
            (
                HostFrame::ProcessRead {
                    id: 40,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    stdout_cursor: 0,
                    stderr_cursor: 0,
                    wait_ms: 0,
                    wait_for_exit: false,
                    owner_key: Some("owner-1".to_owned()),
                    view: ProcessReadView::Stream,
                    watch_idle_secs: Some(60),
                    watch_max_secs: Some(1_800),
                },
                json!({
                    "type": "process_read",
                    "id": 40,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "wait_ms": 0,
                    "owner_key": "owner-1",
                    "watch_idle_secs": 60,
                    "watch_max_secs": 1800,
                }),
            ),
            (
                HostFrame::ProcessWrite {
                    id: 41,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    input: Some("continue\n".to_owned()),
                    signal: None,
                    owner_key: Some("owner-1".to_owned()),
                    watch_idle_secs: Some(60),
                    watch_max_secs: Some(1_800),
                },
                json!({
                    "type": "process_write",
                    "id": 41,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "input": "continue\n",
                    "owner_key": "owner-1",
                    "watch_idle_secs": 60,
                    "watch_max_secs": 1800,
                }),
            ),
            (
                HostFrame::ProcessWrite {
                    id: 33,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    input: Some("yes\n".to_owned()),
                    signal: None,
                    owner_key: None,
                    watch_idle_secs: None,
                    watch_max_secs: None,
                },
                json!({
                    "type": "process_write",
                    "id": 33,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "input": "yes\n",
                }),
            ),
            (
                HostFrame::ProcessWrite {
                    id: 34,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    input: None,
                    signal: Some(ProcessSignal::Interrupt),
                    owner_key: None,
                    watch_idle_secs: None,
                    watch_max_secs: None,
                },
                json!({
                    "type": "process_write",
                    "id": 34,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "signal": "interrupt",
                }),
            ),
            (
                HostFrame::ProcessStop {
                    id: 35,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    stdout_cursor: 40,
                    stderr_cursor: 0,
                    owner_key: None,
                },
                json!({
                    "type": "process_stop",
                    "id": 35,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "stdout_cursor": 40,
                    "stderr_cursor": 0,
                }),
            ),
            (
                HostFrame::ProcessList {
                    id: 36,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    owner_key: None,
                    include_all_background: false,
                },
                json!({
                    "type": "process_list",
                    "id": 36,
                    "bot": "bot-1",
                    "run": "run-1",
                }),
            ),
            (
                HostFrame::ProcessStopScope {
                    bot: "bot-1".to_owned(),
                    owner_key: Some("owner-1".to_owned()),
                    session: None,
                },
                json!({
                    "type": "process_stop_scope",
                    "bot": "bot-1",
                    "owner_key": "owner-1",
                }),
            ),
            (
                HostFrame::ProcessStopRun {
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                },
                json!({ "type": "process_stop_run", "bot": "bot-1", "run": "run-1" }),
            ),
            // Version 29: an update names its request with a string id and
            // omits every optional field it does not carry.
            (
                HostFrame::ApplyUpdate {
                    request_id: "update-1".to_owned(),
                    target_version: "2027.1.1".to_owned(),
                    target_build_id: None,
                    manifest_path: "/api/computer/update/manifest".to_owned(),
                    expected_sha256: None,
                    desktop_feed_ticket: None,
                    install_when_ready: false,
                },
                json!({
                    "type": "apply_update",
                    "request_id": "update-1",
                    "target_version": "2027.1.1",
                    "manifest_path": "/api/computer/update/manifest",
                }),
            ),
            (
                HostFrame::ApplyUpdate {
                    request_id: "update-2".to_owned(),
                    target_version: "2027.1.1".to_owned(),
                    target_build_id: Some("def456".to_owned()),
                    manifest_path: "/api/computer/update/manifest".to_owned(),
                    expected_sha256: Some("ab".repeat(32)),
                    desktop_feed_ticket: Some("ticket-1".to_owned()),
                    install_when_ready: false,
                },
                json!({
                    "type": "apply_update",
                    "request_id": "update-2",
                    "target_version": "2027.1.1",
                    "target_build_id": "def456",
                    "manifest_path": "/api/computer/update/manifest",
                    "expected_sha256": "ab".repeat(32),
                    "desktop_feed_ticket": "ticket-1",
                }),
            ),
            (HostFrame::Ping, json!({ "type": "ping" })),
        ];

        for (frame, expected) in cases {
            assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
            assert_eq!(
                serde_json::from_value::<HostFrame>(expected.clone()).unwrap(),
                frame
            );
        }
    }

    #[test]
    fn every_device_frame_round_trips_as_its_pinned_json() {
        let cases = [
            (
                DeviceFrame::Hello {
                    version: 4,
                    min_version: None,
                    computer: "computer-1".to_owned(),
                    workspace: "/home/me/.neha/workspace".to_owned(),
                    sandbox: true,
                    supports_grants: Some(true),
                    supports_full_access: Some(false),
                    supports_cwd: None,
                    path_style: None,
                    supports_screen: Some(false),
                    supports_local_viewing: false,
                    supports_local_control: false,
                    supports_app_control: false,
                    supports_text_input: false,
                    supports_horizontal_wheel: false,
                    supports_app_scroll_target: false,
                    os: None,
                    permissions: vec![],
                    read_isolation: None,
                    origin: None,
                    connection: None,
                    app_control_driver: Some(AppControlDriver::None),
                    mcp_servers: vec![],
                    mcp_error: None,
                    office_python: None,
                    app_version: None,
                    build_id: None,
                    target_triple: None,
                    update_capability: None,
                    capabilities: Vec::new(),
                    max_background_processes: None,
                    max_background_processes_pinned: None,
                    desktop_auto_install: None,
                    desktop_power: None,
                },
                json!({
                    "type": "hello",
                    "version": 4,
                    "computer": "computer-1",
                    "workspace": "/home/me/.neha/workspace",
                    "sandbox": true,
                    "supports_grants": true,
                    "supports_full_access": false,
                    "supports_screen": false,
                    "permissions": [],
                    "app_control_driver": "none",
                }),
            ),
            (
                DeviceFrame::Result {
                    id: 7,
                    status: ActionStatus::Succeeded,
                    output: output(),
                    picture: None,
                    ui_preview: None,
                },
                json!({
                    "type": "result",
                    "id": 7,
                    "status": "succeeded",
                    "output": { "text": "done", "truncated": false, "omitted_bytes": 0 },
                }),
            ),
            (
                DeviceFrame::Result {
                    id: 11,
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full("screenshot 1280x800 (4 bytes)"),
                    picture: Some(WirePicture {
                        media_type: "image/jpeg".to_owned(),
                        bytes: "AAEC/w".to_owned(),
                        width: 1280,
                        height: 800,
                        display_width: 1280,
                        display_height: 800,
                    }),
                    ui_preview: None,
                },
                json!({
                    "type": "result",
                    "id": 11,
                    "status": "succeeded",
                    "output": { "text": "screenshot 1280x800 (4 bytes)", "truncated": false, "omitted_bytes": 0 },
                    "picture": {
                        "media_type": "image/jpeg",
                        "bytes": "AAEC/w",
                        "width": 1280,
                        "height": 800,
                        "display_width": 1280,
                        "display_height": 800,
                    },
                }),
            ),
            (
                DeviceFrame::Bytes {
                    id: 8,
                    bytes: "AAEC/w".to_owned(),
                },
                json!({ "type": "bytes", "id": 8, "bytes": "AAEC/w" }),
            ),
            (
                DeviceFrame::Failed {
                    id: 9,
                    message: "the Computer went offline".to_owned(),
                },
                json!({
                    "type": "failed",
                    "id": 9,
                    "message": "the Computer went offline",
                }),
            ),
            (
                DeviceFrame::ScreenFailed {
                    session: "session-1".to_owned(),
                    reason: "the screen did not start".to_owned(),
                },
                json!({
                    "type": "screen_failed",
                    "session": "session-1",
                    "reason": "the screen did not start",
                }),
            ),
            (
                DeviceFrame::ControlRejected {
                    session: "session-1".to_owned(),
                    reason: "the display's keyboard map does not support this text".to_owned(),
                },
                json!({
                    "type": "control_rejected",
                    "session": "session-1",
                    "reason": "the display's keyboard map does not support this text",
                }),
            ),
            (
                DeviceFrame::ScreenStopped {
                    session: "session-1".to_owned(),
                },
                json!({ "type": "screen_stopped", "session": "session-1" }),
            ),
            (
                // A version 17 daemon's exit notice carries no owner; the
                // newer fields default to absent.
                DeviceFrame::ProcessEnded {
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    owner_key: None,
                    exit_code: None,
                    signal: None,
                    stop_reason: None,
                    snapshot: None,
                },
                json!({
                    "type": "process_ended",
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                }),
            ),
            (
                DeviceFrame::ProcessEnded {
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    session: "session-1".to_owned(),
                    owner_key: Some("owner-1".to_owned()),
                    exit_code: Some(2),
                    signal: None,
                    stop_reason: Some("hosted_background_ttl".to_owned()),
                    snapshot: Some("build failed\n".to_owned()),
                },
                json!({
                    "type": "process_ended",
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "owner_key": "owner-1",
                    "exit_code": 2,
                    "stop_reason": "hosted_background_ttl",
                    "snapshot": "build failed\n",
                }),
            ),
            (
                DeviceFrame::ProcessWatchFired {
                    bot: "bot-1".to_owned(),
                    owner_key: "owner-1".to_owned(),
                    session: "session-1".to_owned(),
                    watch_id: 3,
                    reason: WatchReason::Idle,
                    snapshot: "$ ".to_owned(),
                },
                json!({
                    "type": "process_watch_fired",
                    "bot": "bot-1",
                    "owner_key": "owner-1",
                    "session": "session-1",
                    "watch_id": 3,
                    "reason": "idle",
                    "snapshot": "$ ",
                }),
            ),
            (
                DeviceFrame::ProcessSync {
                    sessions: vec![SyncedProcessSession {
                        bot: "bot-1".to_owned(),
                        owner_key: "owner-1".to_owned(),
                        session: "session-1".to_owned(),
                        pty: true,
                        running: true,
                        exit_code: None,
                        has_pending_exit_event: false,
                        stdout_cursor: 40,
                        stderr_cursor: 0,
                    }],
                },
                json!({
                    "type": "process_sync",
                    "sessions": [{
                        "bot": "bot-1",
                        "owner_key": "owner-1",
                        "session": "session-1",
                        "pty": true,
                        "running": true,
                        "stdout_cursor": 40,
                        "stderr_cursor": 0,
                    }],
                }),
            ),
            // Version 29: an update progress frame names its request with a
            // string id and omits a percentage or detail it does not carry.
            (
                DeviceFrame::UpdateProgress {
                    request_id: "update-1".to_owned(),
                    stage: UpdateStage::WaitingForIdle,
                    progress_pct: None,
                    message: None,
                },
                json!({
                    "type": "update_progress",
                    "request_id": "update-1",
                    "stage": "waiting_for_idle",
                }),
            ),
            (
                DeviceFrame::UpdateProgress {
                    request_id: "update-1".to_owned(),
                    stage: UpdateStage::Downloading,
                    progress_pct: Some(42),
                    message: None,
                },
                json!({
                    "type": "update_progress",
                    "request_id": "update-1",
                    "stage": "downloading",
                    "progress_pct": 42,
                }),
            ),
            (
                DeviceFrame::UpdateProgress {
                    request_id: "update-1".to_owned(),
                    stage: UpdateStage::Failed,
                    progress_pct: None,
                    message: Some("the artifact digest does not match".to_owned()),
                },
                json!({
                    "type": "update_progress",
                    "request_id": "update-1",
                    "stage": "failed",
                    "message": "the artifact digest does not match",
                }),
            ),
            (DeviceFrame::Pong, json!({ "type": "pong" })),
            (
                DeviceFrame::Permissions {
                    permissions: vec![],
                    desktop_power: None,
                },
                json!({"type":"permissions", "permissions":[]}),
            ),
            (
                DeviceFrame::ScreenGeometryApplied {
                    id: 21,
                    error: None,
                },
                json!({ "type": "screen_geometry_applied", "id": 21 }),
            ),
            (
                DeviceFrame::ScreenGeometryApplied {
                    id: 22,
                    error: Some("the screen could not be resized".to_owned()),
                },
                json!({
                    "type": "screen_geometry_applied",
                    "id": 22,
                    "error": "the screen could not be resized",
                }),
            ),
        ];

        for (frame, expected) in cases {
            assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
            assert_eq!(
                serde_json::from_value::<DeviceFrame>(expected.clone()).unwrap(),
                frame
            );
        }
    }

    #[test]
    fn a_result_preview_round_trips_and_an_older_result_defaults_to_none() {
        let preview = WindowPreview {
            window_id: "w1".to_owned(),
            app_name: "Notes".to_owned(),
            window_title: Some("Doc".to_owned()),
            picture: WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: "AAEC/w".to_owned(),
                width: 640,
                height: 400,
                display_width: 1280,
                display_height: 800,
            },
        };
        let frame = DeviceFrame::Result {
            id: 7,
            status: ActionStatus::Succeeded,
            output: output(),
            picture: None,
            ui_preview: Some(preview),
        };
        let value = serde_json::to_value(&frame).unwrap();
        assert_eq!(value["ui_preview"]["window_id"], "w1");
        assert_eq!(serde_json::from_value::<DeviceFrame>(value).unwrap(), frame);

        let old = json!({
            "type": "result",
            "id": 7,
            "status": "succeeded",
            "output": { "text": "done", "truncated": false, "omitted_bytes": 0 },
        });
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(old).unwrap(),
            DeviceFrame::Result {
                id: 7,
                status: ActionStatus::Succeeded,
                output: output(),
                picture: None,
                ui_preview: None,
            }
        );
    }

    #[test]
    fn a_synced_session_names_a_buffered_exit_only_when_one_waits() {
        let synced = |has_pending_exit_event| SyncedProcessSession {
            bot: "bot-1".to_owned(),
            owner_key: "owner-1".to_owned(),
            session: "session-1".to_owned(),
            pty: false,
            running: false,
            exit_code: Some(5),
            has_pending_exit_event,
            stdout_cursor: 40,
            stderr_cursor: 0,
        };
        let announced = serde_json::to_value(synced(true)).unwrap();
        assert_eq!(announced["has_pending_exit_event"], true);
        assert_eq!(
            serde_json::from_value::<SyncedProcessSession>(announced).unwrap(),
            synced(true)
        );
        // A frame that omits the flag still reads as "no buffered exit", so
        // the Space falls back to its own reconciliation.
        let silent = serde_json::to_value(synced(false)).unwrap();
        assert!(silent.get("has_pending_exit_event").is_none());
        assert_eq!(
            serde_json::from_value::<SyncedProcessSession>(silent).unwrap(),
            synced(false)
        );
    }

    #[test]
    fn a_frame_from_before_screen_generations_carries_none() {
        // A Space written before screen generations sends neither an action's
        // expected generation nor a control notice's; a newer Computer reads
        // action as unknown and the notice as generation zero.
        let action = serde_json::from_value::<HostFrame>(json!({
            "type": "action",
            "id": 3,
            "bot": "bot-1",
            "action": { "kind": "screen", "command": { "kind": "screenshot" } },
        }))
        .unwrap();
        assert!(matches!(
            action,
            HostFrame::Action {
                screen_generation: None,
                ..
            }
        ));
        let mode = serde_json::from_value::<HostFrame>(json!({
            "type": "control_mode",
            "session": "session-1",
            "bot": "bot-1",
            "controlled": false,
        }))
        .unwrap();
        assert!(matches!(mode, HostFrame::ControlMode { generation: 0, .. }));
    }

    #[test]
    fn a_frame_without_an_access_field_carries_the_default_access() {
        // An older Space sends no access; a newer Computer must read that as
        // the default access rather than refuse the frame.
        let read = serde_json::from_value::<HostFrame>(json!({
            "type": "read",
            "id": 1,
            "bot": "bot-1",
            "path": "notes.txt",
        }))
        .unwrap();
        assert!(matches!(
            read,
            HostFrame::Read {
                access: super::AccessFrame {
                    current_grants: None,
                    current_read_grants: None,
                    full_access: false,
                    ref write_roots,
                    read_roots: _,
                },
                ..
            } if write_roots.is_empty()
        ));
        let write = serde_json::from_value::<HostFrame>(json!({
            "type": "write",
            "id": 2,
            "bot": "bot-1",
            "path": "notes.txt",
            "bytes": "aGVsbG8",
        }))
        .unwrap();
        assert!(matches!(
            write,
            HostFrame::Write {
                access: super::AccessFrame {
                    current_grants: None,
                    current_read_grants: None,
                    full_access: false,
                    ref write_roots,
                    read_roots: _,
                },
                ..
            } if write_roots.is_empty()
        ));
    }

    #[test]
    fn a_greeting_without_capabilities_leaves_them_to_the_sandbox() {
        // A daemon written before the capability fields sends neither; the
        // Space derives them from `sandbox` rather than reading a default.
        let hello = serde_json::from_value::<DeviceFrame>(json!({
            "type": "hello",
            "version": 2,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
        }))
        .unwrap();
        assert!(matches!(
            hello,
            DeviceFrame::Hello {
                supports_grants: None,
                supports_full_access: None,
                supports_cwd: None,
                path_style: None,
                supports_text_input: false,
                supports_horizontal_wheel: false,
                supports_app_scroll_target: false,
                os: None,
                ..
            }
        ));
    }

    #[test]
    fn a_greeting_declares_text_input_horizontal_wheel_and_its_platform() {
        let hello = DeviceFrame::Hello {
            version: CHANNEL_VERSION,
            min_version: None,
            computer: "computer-1".to_owned(),
            workspace: "/home/me/.neha/workspace".to_owned(),
            sandbox: true,
            supports_grants: Some(true),
            supports_full_access: Some(false),
            supports_cwd: Some(true),
            path_style: None,
            supports_screen: Some(true),
            supports_local_viewing: true,
            supports_local_control: true,
            supports_app_control: true,
            supports_text_input: true,
            supports_horizontal_wheel: true,
            supports_app_scroll_target: true,
            os: Some(PlatformOs::Linux),
            read_isolation: None,
            permissions: vec![],
            origin: None,
            connection: None,
            app_control_driver: Some(AppControlDriver::None),
            mcp_servers: vec![],
            mcp_error: None,
            office_python: None,
            app_version: None,
            build_id: None,
            target_triple: None,
            update_capability: None,
            capabilities: Vec::new(),
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
        };
        let json = serde_json::to_value(&hello).unwrap();
        assert_eq!(json["supports_text_input"], true);
        assert_eq!(json["supports_horizontal_wheel"], true);
        assert_eq!(json["supports_app_scroll_target"], true);
        assert_eq!(json["os"], "linux");
        assert_eq!(json["app_control_driver"], "none");
        assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), hello);
        assert_eq!(serde_json::to_value(PlatformOs::Macos).unwrap(), "macos");
        assert_eq!(
            serde_json::to_value(PlatformOs::Windows).unwrap(),
            "windows"
        );
    }

    #[test]
    fn a_frame_with_an_unknown_type_or_kind_is_refused() {
        assert!(serde_json::from_value::<HostFrame>(json!({ "type": "reboot" })).is_err());
        assert!(
            serde_json::from_value::<HostFrame>(json!({
                "type": "screen_geometry",
                "geometry": "ultrawide",
            }))
            .is_err(),
            "only the two allowlisted resolution tiers are accepted"
        );
        // A picture is not a frame of its own: it travels inside its result.
        assert!(
            serde_json::from_value::<DeviceFrame>(json!({
                "type": "picture",
                "id": 1,
                "media_type": "image/jpeg",
                "bytes": "AAEC/w",
                "width": 1,
                "height": 1,
                "display_width": 1,
                "display_height": 1,
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<WireAction>(
                json!({ "kind": "delete_everything", "path": "x" })
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<ControlEvent>(json!({ "kind": "tap" })).is_err(),
            "a control event is one of the events a viewer sends"
        );
    }

    #[test]
    fn wire_actions_convert_to_and_from_actions() {
        let actions = [
            Action::Shell {
                command: "pwd".to_owned(),
            },
            Action::ReadFile {
                path: "notes.txt".to_owned(),
                offset: None,
                limit: None,
            },
            Action::ReadFile {
                path: "notes.txt".to_owned(),
                offset: Some(10),
                limit: Some(50),
            },
            Action::WriteFile {
                path: "notes.txt".to_owned(),
                content: "hello".to_owned(),
            },
            Action::AppendFile {
                path: "notes.txt".to_owned(),
                content: " world".to_owned(),
            },
            Action::EditFile {
                path: "notes.txt".to_owned(),
                old_string: "hello".to_owned(),
                new_string: "hi".to_owned(),
                replace_all: false,
            },
            Action::EditFile {
                path: "notes.txt".to_owned(),
                old_string: "a".to_owned(),
                new_string: "b".to_owned(),
                replace_all: true,
            },
            Action::ListFiles {
                path: ".".to_owned(),
            },
            Action::RunScript {
                name: "summarize.sh".to_owned(),
                content: "#!/bin/sh\n".to_owned(),
                arguments: vec!["one".to_owned(), "two words".to_owned()],
            },
        ];

        for action in actions {
            let wire = WireAction::from(action.clone());
            assert_eq!(Action::from(wire), action);
        }
    }

    #[test]
    fn read_file_window_and_edit_file_preserve_wire_compatibility() {
        // Omitted offset/limit keeps the exact legacy JSON shape for older daemons.
        let legacy_read = WireAction::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        };
        let legacy_json = serde_json::to_value(&legacy_read).unwrap();
        assert_eq!(
            legacy_json,
            json!({"kind": "read_file", "path": "notes.txt"})
        );
        assert_eq!(
            serde_json::from_value::<WireAction>(legacy_json).unwrap(),
            legacy_read
        );

        // Present offset/limit round-trips cleanly.
        let windowed_read = WireAction::ReadFile {
            path: "notes.txt".to_owned(),
            offset: Some(15),
            limit: Some(100),
        };
        let windowed_json = serde_json::to_value(&windowed_read).unwrap();
        assert_eq!(
            windowed_json,
            json!({"kind": "read_file", "path": "notes.txt", "offset": 15, "limit": 100})
        );
        assert_eq!(
            serde_json::from_value::<WireAction>(windowed_json).unwrap(),
            windowed_read
        );

        // EditFile omits default `replace_all: false` and preserves `replace_all: true`.
        let single_edit = WireAction::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "before".to_owned(),
            new_string: "after".to_owned(),
            replace_all: false,
        };
        let single_json = serde_json::to_value(&single_edit).unwrap();
        assert_eq!(
            single_json,
            json!({
                "kind": "edit_file",
                "path": "notes.txt",
                "old_string": "before",
                "new_string": "after"
            })
        );
        assert_eq!(
            serde_json::from_value::<WireAction>(single_json).unwrap(),
            single_edit
        );

        let all_edit = WireAction::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "before".to_owned(),
            new_string: "".to_owned(),
            replace_all: true,
        };
        let all_json = serde_json::to_value(&all_edit).unwrap();
        assert_eq!(
            all_json,
            json!({
                "kind": "edit_file",
                "path": "notes.txt",
                "old_string": "before",
                "new_string": "",
                "replace_all": true
            })
        );
        assert_eq!(
            serde_json::from_value::<WireAction>(all_json).unwrap(),
            all_edit
        );
    }
}

#[cfg(test)]
mod working_dir_fallback_tests {
    use serde_json::json;

    use super::{
        AccessFrame, AppControlDriver, CHANNEL_VERSION, ChannelMode, ComputerMcpServerConfig,
        DeviceFrame, HelloRejectReason, HostFrame, McpContentBlock, McpServerInfo, McpServerState,
        McpToolInfo, PlatformOs, UpdateStage, WireAction, WirePicture,
    };

    #[test]
    fn an_action_working_dir_fallback_defaults_off_and_round_trips() {
        let old: HostFrame = serde_json::from_value(serde_json::json!({
            "type": "action",
            "id": 1,
            "bot": "bot-1",
            "action": { "kind": "shell", "command": "pwd" },
            "working_dir": "/tmp/project",
        }))
        .unwrap();
        let HostFrame::Action {
            working_dir_fallback,
            ..
        } = &old
        else {
            panic!("an action frame decodes as an action");
        };
        assert!(!working_dir_fallback, "an old Space sends no fallback flag");

        let frame = HostFrame::Action {
            id: 2,
            bot: "bot-1".to_owned(),
            bot_folder: None,
            ensure_shared: false,
            action: WireAction::Shell {
                command: "pwd".to_owned(),
            },
            working_dir: Some("/tmp/project".to_owned()),
            working_dir_fallback: true,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,

            workspace: None,
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(text.contains("\"working_dir_fallback\":true"), "{text}");
        assert_eq!(serde_json::from_str::<HostFrame>(&text).unwrap(), frame);
    }

    #[test]
    fn read_and_write_working_dir_fallbacks_default_off_and_round_trip() {
        let old_read: HostFrame = serde_json::from_value(serde_json::json!({
            "type": "read",
            "id": 1,
            "bot": "bot-1",
            "path": "notes.txt",
            "working_dir": "/tmp/project",
        }))
        .unwrap();
        let HostFrame::Read {
            working_dir_fallback,
            ..
        } = &old_read
        else {
            panic!("a read frame decodes as a read");
        };
        assert!(!working_dir_fallback, "an old Space sends no fallback flag");

        let read = HostFrame::Read {
            id: 2,
            bot: "bot-1".to_owned(),
            bot_folder: None,
            path: "notes.txt".to_owned(),
            working_dir: Some("/tmp/project".to_owned()),
            working_dir_fallback: true,
            access: AccessFrame::default(),

            workspace: None,
        };
        let text = serde_json::to_string(&read).unwrap();
        assert!(text.contains("\"working_dir_fallback\":true"), "{text}");
        assert_eq!(serde_json::from_str::<HostFrame>(&text).unwrap(), read);

        let old_write: HostFrame = serde_json::from_value(serde_json::json!({
            "type": "write",
            "id": 3,
            "bot": "bot-1",
            "path": "notes.txt",
            "bytes": "",
        }))
        .unwrap();
        let HostFrame::Write {
            working_dir,
            working_dir_fallback,
            ..
        } = &old_write
        else {
            panic!("a write frame decodes as a write");
        };
        assert!(working_dir.is_none(), "an old Space sends no working dir");
        assert!(!working_dir_fallback, "an old Space sends no fallback flag");

        let write = HostFrame::Write {
            id: 4,
            bot: "bot-1".to_owned(),
            bot_folder: None,
            path: "notes.txt".to_owned(),
            bytes: String::new(),
            working_dir: Some("/tmp/project".to_owned()),
            working_dir_fallback: true,
            access: AccessFrame::default(),

            workspace: None,
        };
        let text = serde_json::to_string(&write).unwrap();
        assert!(text.contains("\"working_dir\":\"/tmp/project\""), "{text}");
        assert!(text.contains("\"working_dir_fallback\":true"), "{text}");
        assert_eq!(serde_json::from_str::<HostFrame>(&text).unwrap(), write);

        // A new Space with no fallback omits the flag, matching old readers.
        let plain = HostFrame::Read {
            id: 5,
            bot: "bot-1".to_owned(),
            bot_folder: None,
            path: "notes.txt".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),

            workspace: None,
        };
        let text = serde_json::to_string(&plain).unwrap();
        assert!(!text.contains("working_dir_fallback"), "{text}");
        assert!(!text.contains("working_dir"), "{text}");
    }

    #[test]
    fn computer_mcp_frames_carry_only_their_declared_fields() {
        let list = HostFrame::McpList {
            id: 41,
            server: "chrome-devtools".to_owned(),
            refresh: false,
        };
        let json = serde_json::to_value(&list).unwrap();
        assert_eq!(
            json,
            json!({ "type": "mcp_list", "id": 41, "server": "chrome-devtools" })
        );
        assert_eq!(serde_json::from_value::<HostFrame>(json).unwrap(), list);

        let live_list = HostFrame::McpList {
            id: 42,
            server: "chrome-devtools".to_owned(),
            refresh: true,
        };
        let live_json = serde_json::to_value(&live_list).unwrap();
        assert_eq!(
            live_json,
            json!({ "type": "mcp_list", "id": 42, "server": "chrome-devtools", "refresh": true })
        );
        assert_eq!(
            serde_json::from_value::<HostFrame>(live_json).unwrap(),
            live_list
        );

        let call = HostFrame::McpCall {
            id: 42,
            bot: "bot-1".to_owned(),
            server: "playwright".to_owned(),
            tool: "browser_navigate".to_owned(),
            arguments: json!({ "url": "https://example.com" }),
        };
        let json = serde_json::to_value(&call).unwrap();
        assert_eq!(
            json,
            json!({
                "type": "mcp_call",
                "id": 42,
                "bot": "bot-1",
                "server": "playwright",
                "tool": "browser_navigate",
                "arguments": { "url": "https://example.com" },
            })
        );
        // The wire shape itself has no place for a Space credential: a frame
        // cannot carry an env, credential, or secret field.
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for field in [
            "env",
            "secret",
            "secrets",
            "credential",
            "token",
            "headers",
            "url",
        ] {
            assert!(
                !keys.contains(&field),
                "a Computer MCP frame has no {field}"
            );
        }
        assert_eq!(serde_json::from_value::<HostFrame>(json).unwrap(), call);
        assert_eq!(list.request_id(), Some(41));
        assert_eq!(call.request_id(), Some(42));
    }

    #[test]
    fn computer_mcp_configuration_frames_round_trip_the_complete_server_table() {
        let servers = vec![ComputerMcpServerConfig {
            name: "chrome-devtools".to_owned(),
            command: "npx".to_owned(),
            args: vec!["-y".to_owned(), "chrome-devtools-mcp".to_owned()],
            env: std::collections::BTreeMap::from([(
                "API_TOKEN".to_owned(),
                "owner-local-value".to_owned(),
            )]),
            cwd: Some("/home/ada/work".to_owned()),
            idle_timeout_secs: Some(600),
            startup_timeout_secs: Some(30),
            call_timeout_secs: Some(120),
        }];
        let get = HostFrame::McpConfigGet { id: 43 };
        assert_eq!(get.request_id(), Some(43));
        let wire = serde_json::to_value(&get).unwrap();
        assert_eq!(wire, json!({ "type": "mcp_config_get", "id": 43 }));
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), get);

        let set = HostFrame::McpConfigSet {
            id: 44,
            servers: servers.clone(),
        };
        assert_eq!(set.request_id(), Some(44));
        let wire = serde_json::to_value(&set).unwrap();
        assert_eq!(wire["type"], "mcp_config_set");
        assert_eq!(wire["id"], 44);
        assert_eq!(wire["servers"][0]["name"], "chrome-devtools");
        assert_eq!(wire["servers"][0]["cwd"], "/home/ada/work");
        assert_eq!(wire["servers"][0]["idle_timeout_secs"], 600);
        assert_eq!(wire["servers"][0]["startup_timeout_secs"], 30);
        assert_eq!(wire["servers"][0]["call_timeout_secs"], 120);
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), set);

        let answer = DeviceFrame::McpConfig {
            id: 45,
            servers: servers.clone(),
            error: None,
        };
        let wire = serde_json::to_value(&answer).unwrap();
        assert_eq!(
            wire,
            json!({
                "type": "mcp_config",
                "id": 45,
                "servers": [{
                    "name": "chrome-devtools",
                    "command": "npx",
                    "args": ["-y", "chrome-devtools-mcp"],
                    "env": { "API_TOKEN": "owner-local-value" },
                    "cwd": "/home/ada/work",
                    "idle_timeout_secs": 600,
                    "startup_timeout_secs": 30,
                    "call_timeout_secs": 120,
                }],
            })
        );
        assert_eq!(serde_json::from_value::<DeviceFrame>(wire).unwrap(), answer);

        let refused = DeviceFrame::McpConfig {
            id: 46,
            servers: Vec::new(),
            error: Some("the Computer MCP server \"broken\" needs a command".to_owned()),
        };
        let wire = serde_json::to_value(&refused).unwrap();
        assert_eq!(
            wire,
            json!({
                "type": "mcp_config",
                "id": 46,
                "error": "the Computer MCP server \"broken\" needs a command",
            })
        );
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            refused
        );

        let inventory = DeviceFrame::McpInventoryUpdated {
            servers: vec![McpServerInfo {
                name: "chrome-devtools".to_owned(),
                state: McpServerState::Running,
                tool_count: Some(12),
            }],
            error: None,
        };
        let wire = serde_json::to_value(&inventory).unwrap();
        assert_eq!(
            wire,
            json!({
                "type": "mcp_inventory_updated",
                "servers": [{
                    "name": "chrome-devtools",
                    "state": "running",
                    "tool_count": 12,
                }],
            })
        );
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(wire).unwrap(),
            inventory
        );

        let remove = HostFrame::RemoveEmptyBotDir {
            workspace_dir: "bot-1".to_owned(),
        };
        assert_eq!(remove.request_id(), None);
        let wire = serde_json::to_value(&remove).unwrap();
        assert_eq!(
            wire,
            json!({ "type": "remove_empty_bot_dir", "workspace_dir": "bot-1" })
        );
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), remove);

        // An older peer's frame keeps its exact shape and decodes unchanged.
        let old = serde_json::from_value::<HostFrame>(json!({
            "type": "mcp_list",
            "id": 41,
            "server": "chrome-devtools",
        }))
        .unwrap();
        assert!(matches!(old, HostFrame::McpList { id: 41, .. }));
        // A response written before optional fields existed still decodes.
        let old_answer = serde_json::from_value::<DeviceFrame>(json!({
            "type": "mcp_config",
            "id": 47,
        }))
        .unwrap();
        assert_eq!(
            old_answer,
            DeviceFrame::McpConfig {
                id: 47,
                servers: Vec::new(),
                error: None,
            }
        );
    }

    #[test]
    fn computer_mcp_configuration_debug_redacts_environment_values() {
        let config = ComputerMcpServerConfig {
            name: "s".to_owned(),
            command: "npx".to_owned(),
            args: Vec::new(),
            env: std::collections::BTreeMap::from([(
                "API_TOKEN".to_owned(),
                "owner-local-secret".to_owned(),
            )]),
            cwd: None,
            idle_timeout_secs: None,
            startup_timeout_secs: None,
            call_timeout_secs: None,
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("owner-local-secret"), "{debug}");
        assert!(debug.contains("1 entries redacted"), "{debug}");
    }

    #[test]
    fn computer_mcp_answers_round_trip_text_and_a_bounded_picture() {
        let picture = WirePicture {
            media_type: "image/jpeg".to_owned(),
            bytes: "AAEC/w".to_owned(),
            width: 640,
            height: 480,
            display_width: 640,
            display_height: 480,
        };
        let tools = DeviceFrame::McpTools {
            id: 51,
            server: "chrome-devtools".to_owned(),
            tools: Some(vec![McpToolInfo {
                name: "take_screenshot".to_owned(),
                description: "Capture the page.".to_owned(),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only_hint: Some(true),
                destructive_hint: false,
            }]),
            error: None,
        };
        let json = serde_json::to_value(&tools).unwrap();
        assert_eq!(
            json,
            json!({
                "type": "mcp_tools",
                "id": 51,
                "server": "chrome-devtools",
                "tools": [{
                    "name": "take_screenshot",
                    "description": "Capture the page.",
                    "input_schema": { "type": "object", "properties": {} },
                    "read_only_hint": true,
                }],
            })
        );
        assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), tools);

        let result = DeviceFrame::McpResult {
            id: 52,
            content: vec![
                McpContentBlock::Text {
                    text: "captured".to_owned(),
                },
                McpContentBlock::Image {
                    picture: picture.clone(),
                },
            ],
            is_error: false,
        };
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(
            json,
            json!({
                "type": "mcp_result",
                "id": 52,
                "content": [
                    { "type": "text", "text": "captured" },
                    { "type": "image", "picture": {
                        "media_type": "image/jpeg",
                        "bytes": "AAEC/w",
                        "width": 640,
                        "height": 480,
                        "display_width": 640,
                        "display_height": 480,
                    }},
                ],
                "is_error": false,
            })
        );
        assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), result);

        let failed = DeviceFrame::McpTools {
            id: 53,
            server: "broken".to_owned(),
            tools: None,
            error: Some("the MCP server did not answer in time".to_owned()),
        };
        let json = serde_json::to_value(&failed).unwrap();
        assert_eq!(
            json,
            json!({
                "type": "mcp_tools",
                "id": 53,
                "server": "broken",
                "error": "the MCP server did not answer in time",
            })
        );
    }

    #[test]
    fn a_greeting_reports_configured_mcp_servers_without_credentials() {
        let hello = DeviceFrame::Hello {
            version: CHANNEL_VERSION,
            min_version: None,
            computer: "computer-1".to_owned(),
            workspace: "/home/me/.neha/workspace".to_owned(),
            sandbox: false,
            supports_grants: Some(false),
            supports_full_access: Some(true),
            supports_cwd: Some(true),
            path_style: None,
            supports_screen: Some(true),
            supports_local_viewing: true,
            supports_local_control: true,
            supports_app_control: false,
            supports_text_input: true,
            supports_horizontal_wheel: true,
            supports_app_scroll_target: false,
            os: Some(PlatformOs::Linux),
            read_isolation: None,
            permissions: vec![],
            origin: None,
            connection: None,
            app_control_driver: Some(AppControlDriver::None),
            mcp_servers: vec![McpServerInfo {
                name: "chrome-devtools".to_owned(),
                state: McpServerState::Idle,
                tool_count: None,
            }],
            mcp_error: None,
            office_python: None,
            app_version: None,
            build_id: None,
            target_triple: None,
            update_capability: None,
            capabilities: Vec::new(),
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
        };
        let text = serde_json::to_string(&hello).unwrap();
        assert!(text.contains("\"mcp_servers\""), "{text}");
        assert!(text.contains("\"state\":\"idle\""), "{text}");
        assert_eq!(serde_json::from_str::<DeviceFrame>(&text).unwrap(), hello);

        // A version 21 daemon's greeting has no field and still decodes.
        let old: DeviceFrame = serde_json::from_value(json!({
            "type": "hello",
            "version": 21,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
            "permissions": [],
        }))
        .unwrap();
        let DeviceFrame::Hello { mcp_servers, .. } = old else {
            panic!("an old greeting decodes as a Hello");
        };
        assert!(mcp_servers.is_empty());
    }

    #[test]
    fn a_greeting_round_trips_a_managed_office_python_and_omits_it_when_absent() {
        let python = r"C:\Users\Ada\.neha\runtime\office\Scripts\python.exe".to_owned();
        let hello = DeviceFrame::Hello {
            version: CHANNEL_VERSION,
            min_version: None,
            computer: "computer-1".to_owned(),
            workspace: "/home/me/.neha/workspace".to_owned(),
            sandbox: false,
            supports_grants: Some(false),
            supports_full_access: Some(true),
            supports_cwd: Some(true),
            path_style: Some(neha::folder::PathStyle::Windows),
            supports_screen: Some(true),
            supports_local_viewing: true,
            supports_local_control: true,
            supports_app_control: false,
            supports_text_input: true,
            supports_horizontal_wheel: true,
            supports_app_scroll_target: true,
            os: Some(PlatformOs::Windows),
            read_isolation: None,
            permissions: vec![],
            origin: None,
            connection: None,
            app_control_driver: Some(AppControlDriver::None),
            mcp_servers: vec![],
            mcp_error: None,
            office_python: Some(python.clone()),
            app_version: None,
            build_id: None,
            target_triple: None,
            update_capability: None,
            capabilities: Vec::new(),
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
        };
        let json = serde_json::to_value(&hello).unwrap();
        assert_eq!(
            json["office_python"], python,
            "a reported managed Python travels in the greeting"
        );
        assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), hello);

        let mut absent = hello.clone();
        if let DeviceFrame::Hello { office_python, .. } = &mut absent {
            *office_python = None;
        }
        let json = serde_json::to_value(&absent).unwrap();
        assert!(
            json.get("office_python").is_none(),
            "an absent managed Python is omitted from the greeting: {json}"
        );
        assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), absent);

        // A greeting written before the field existed still decodes.
        let old: DeviceFrame = serde_json::from_value(json!({
            "type": "hello",
            "version": CHANNEL_VERSION,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
            "permissions": [],
        }))
        .unwrap();
        let DeviceFrame::Hello { office_python, .. } = old else {
            panic!("an old greeting decodes as a Hello");
        };
        assert_eq!(
            office_python, None,
            "an older greeting carries no managed office Python"
        );
    }

    #[test]
    fn a_v27_welcome_stays_bare_and_v28_welcome_carries_space_metadata() {
        let legacy = HostFrame::Welcome {
            mode: None,
            space_version: None,
            space_build_id: None,
            space_channel_version: None,
            min_channel_version: None,
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        };
        assert_eq!(
            serde_json::to_string(&legacy).expect("a legacy welcome serializes"),
            r#"{"type":"welcome"}"#,
            "a version 27 Computer must receive only the bare acknowledgement"
        );
        assert_eq!(
            serde_json::from_str::<HostFrame>(r#"{"type":"welcome"}"#).expect("old JSON decodes"),
            legacy
        );

        let full = HostFrame::Welcome {
            mode: Some(ChannelMode::Full),
            space_version: Some("2026.12.1".to_owned()),
            space_build_id: Some("abc123".to_owned()),
            space_channel_version: Some(28),
            min_channel_version: Some(27),
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        };
        let expected = json!({
            "type": "welcome",
            "mode": "full",
            "space_version": "2026.12.1",
            "space_build_id": "abc123",
            "space_channel_version": 28,
            "min_channel_version": 27,
        });
        assert_eq!(serde_json::to_value(&full).unwrap(), expected);
        assert_eq!(serde_json::from_value::<HostFrame>(expected).unwrap(), full);
    }

    #[test]
    fn the_permanent_maintenance_frames_decode_as_pinned_json() {
        let cases = [
            (
                HostFrame::Welcome {
                    mode: Some(ChannelMode::UpdateOnly),
                    space_version: Some("2026.12.1".to_owned()),
                    space_build_id: Some("abc123".to_owned()),
                    space_channel_version: Some(29),
                    min_channel_version: Some(28),
                    negotiated_channel_version: None,
                    capabilities: Vec::new(),
                },
                json!({
                    "type": "welcome",
                    "mode": "update_only",
                    "space_version": "2026.12.1",
                    "space_build_id": "abc123",
                    "space_channel_version": 29,
                    "min_channel_version": 28,
                }),
            ),
            (HostFrame::Ping, json!({"type": "ping"})),
            (
                HostFrame::HelloRejected {
                    reason: HelloRejectReason::VersionMismatch,
                    space_version: "2026.12.1".to_owned(),
                    space_channel_version: 28,
                    min_channel_version: 27,
                },
                json!({
                    "type": "hello_rejected",
                    "reason": "version_mismatch",
                    "space_version": "2026.12.1",
                    "space_channel_version": 28,
                    "min_channel_version": 27,
                }),
            ),
            (
                HostFrame::HelloRejected {
                    reason: HelloRejectReason::SpaceOutdated,
                    space_version: "2026.12.1".to_owned(),
                    space_channel_version: 28,
                    min_channel_version: 27,
                },
                json!({
                    "type": "hello_rejected",
                    "reason": "space_outdated",
                    "space_version": "2026.12.1",
                    "space_channel_version": 28,
                    "min_channel_version": 27,
                }),
            ),
        ];
        for (frame, expected) in cases {
            assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
            assert_eq!(
                serde_json::from_value::<HostFrame>(expected.clone()).unwrap(),
                frame
            );
        }
        let pong = serde_json::to_value(DeviceFrame::Pong).unwrap();
        assert_eq!(pong, json!({"type": "pong"}));
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(pong).unwrap(),
            DeviceFrame::Pong
        );
        // A future update_only channel must stay decodable with today's reader.
        let update_only = json!({
            "type": "welcome",
            "mode": "update_only",
            "space_version": "2027.1.1",
            "space_build_id": "def456",
            "space_channel_version": 31,
            "min_channel_version": 28,
        });
        assert_eq!(
            serde_json::from_value::<HostFrame>(update_only).unwrap(),
            HostFrame::Welcome {
                mode: Some(ChannelMode::UpdateOnly),
                space_version: Some("2027.1.1".to_owned()),
                space_build_id: Some("def456".to_owned()),
                space_channel_version: Some(31),
                min_channel_version: Some(28),
                negotiated_channel_version: None,
                capabilities: Vec::new(),
            }
        );
    }

    #[test]
    fn a_greeting_carries_update_metadata_only_when_declared() {
        let declared: DeviceFrame = serde_json::from_value(json!({
            "type": "hello",
            "version": CHANNEL_VERSION,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": true,
            "app_version": "2026.12.1",
            "build_id": "abc123",
            "target_triple": "x86_64-unknown-linux-gnu",
            "update_capability": { "kind": "manual_only", "reason": "package_manager" },
        }))
        .expect("a greeting with update metadata decodes");
        let DeviceFrame::Hello {
            app_version,
            build_id,
            target_triple,
            update_capability,
            ..
        } = declared
        else {
            panic!("a greeting decodes as a Hello");
        };
        assert_eq!(app_version.as_deref(), Some("2026.12.1"));
        assert_eq!(build_id.as_deref(), Some("abc123"));
        assert_eq!(target_triple.as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert_eq!(
            update_capability,
            Some(neha::computer::ComputerUpdateCapability::ManualOnly {
                reason: neha::computer::UpdateUnavailableReason::PackageManager,
            })
        );

        // A greeting written before these fields decodes them as absent, and
        // a bare greeting serializes without them.
        let old: DeviceFrame = serde_json::from_value(json!({
            "type": "hello",
            "version": 27,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
        }))
        .expect("an older greeting decodes");
        let DeviceFrame::Hello {
            app_version,
            build_id,
            target_triple,
            update_capability,
            ..
        } = old
        else {
            panic!("a greeting decodes as a Hello");
        };
        assert_eq!(
            (app_version, build_id, target_triple, update_capability),
            (None, None, None, None)
        );
    }

    /// The update frames must stay decodable for as long as the window keeps
    /// versions 27 and 28 online: a v27 Computer still reads the bare welcome
    /// it always did, a v28 Computer reads the maintenance metadata, and the
    /// v29 frames are pinned in both their minimal and their full shape. A
    /// field a future version adds is ignored rather than refused, so an older
    /// reader keeps decoding; an unknown stage is refused so a reader never
    /// misreports a stage it does not know.
    #[test]
    fn update_frames_stay_decodable_across_the_compatibility_window() {
        // Version 27: the greeting answer stays the bare unit variant.
        let v27_welcome = json!({"type": "welcome"});
        assert_eq!(
            serde_json::from_value::<HostFrame>(v27_welcome.clone()).unwrap(),
            HostFrame::Welcome {
                mode: None,
                space_version: None,
                space_build_id: None,
                space_channel_version: None,
                min_channel_version: None,
                negotiated_channel_version: None,
                capabilities: Vec::new(),
            }
        );
        assert_eq!(
            serde_json::to_value(serde_json::from_value::<HostFrame>(v27_welcome).unwrap())
                .unwrap(),
            json!({"type": "welcome"})
        );
        let v27_hello = json!({
            "type": "hello",
            "version": 27,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
        });
        assert!(serde_json::from_value::<DeviceFrame>(v27_hello).is_ok());

        // Version 28: the maintenance welcome and the structured refusal.
        let v28_welcome = json!({
            "type": "welcome",
            "mode": "update_only",
            "space_version": "2026.12.1",
            "space_build_id": "abc123",
            "space_channel_version": 28,
            "min_channel_version": 27,
        });
        assert_eq!(
            serde_json::from_value::<HostFrame>(v28_welcome.clone()).unwrap(),
            HostFrame::Welcome {
                mode: Some(ChannelMode::UpdateOnly),
                space_version: Some("2026.12.1".to_owned()),
                space_build_id: Some("abc123".to_owned()),
                space_channel_version: Some(28),
                min_channel_version: Some(27),
                negotiated_channel_version: None,
                capabilities: Vec::new(),
            }
        );
        assert_eq!(
            serde_json::to_value(&HostFrame::HelloRejected {
                reason: HelloRejectReason::VersionMismatch,
                space_version: "2026.12.1".to_owned(),
                space_channel_version: 28,
                min_channel_version: 27,
            })
            .unwrap(),
            json!({
                "type": "hello_rejected",
                "reason": "version_mismatch",
                "space_version": "2026.12.1",
                "space_channel_version": 28,
                "min_channel_version": 27,
            })
        );

        // Version 29: the update request, minimal and full.
        let apply_minimal = json!({
            "type": "apply_update",
            "request_id": "update-1",
            "target_version": "2027.1.1",
            "manifest_path": "/api/computer/update/manifest",
        });
        let apply_full = json!({
            "type": "apply_update",
            "request_id": "update-2",
            "target_version": "2027.1.1",
            "target_build_id": "def456",
            "manifest_path": "/api/computer/update/manifest",
            "expected_sha256": "abababababababababababababababababababababababababababababababab",
            "desktop_feed_ticket": "ticket-1",
        });
        for (wire, expected) in [
            (
                apply_minimal,
                HostFrame::ApplyUpdate {
                    request_id: "update-1".to_owned(),
                    target_version: "2027.1.1".to_owned(),
                    target_build_id: None,
                    manifest_path: "/api/computer/update/manifest".to_owned(),
                    expected_sha256: None,
                    desktop_feed_ticket: None,
                    install_when_ready: false,
                },
            ),
            (
                apply_full,
                HostFrame::ApplyUpdate {
                    request_id: "update-2".to_owned(),
                    target_version: "2027.1.1".to_owned(),
                    target_build_id: Some("def456".to_owned()),
                    manifest_path: "/api/computer/update/manifest".to_owned(),
                    expected_sha256: Some("ab".repeat(32)),
                    desktop_feed_ticket: Some("ticket-1".to_owned()),
                    install_when_ready: false,
                },
            ),
        ] {
            assert_eq!(
                serde_json::from_value::<HostFrame>(wire.clone()).unwrap(),
                expected
            );
            assert_eq!(serde_json::to_value(&expected).unwrap(), wire);
        }
        // A field a future version adds is ignored, never refused.
        let future_apply = json!({
            "type": "apply_update",
            "request_id": "update-3",
            "target_version": "2027.1.1",
            "manifest_path": "/api/computer/update/manifest",
            "sha512": "…",
        });
        assert_eq!(
            serde_json::from_value::<HostFrame>(future_apply)
                .unwrap()
                .update_request_id(),
            Some("update-3")
        );
        assert_eq!(
            serde_json::from_value::<HostFrame>(json!({"type": "ping"}))
                .unwrap()
                .update_request_id(),
            None
        );

        // Every stage keeps its snake_case spelling, and a progress frame
        // serializes back to exactly the bytes it decoded from.
        for (stage, spelling) in [
            (UpdateStage::Queued, "queued"),
            (UpdateStage::WaitingForIdle, "waiting_for_idle"),
            (UpdateStage::Downloading, "downloading"),
            (UpdateStage::Verifying, "verifying"),
            (UpdateStage::Installing, "installing"),
            (UpdateStage::Restarting, "restarting"),
            (UpdateStage::Succeeded, "succeeded"),
            (UpdateStage::RolledBack, "rolled_back"),
            (UpdateStage::Failed, "failed"),
        ] {
            let minimal = json!({"type": "update_progress", "request_id": "u", "stage": spelling});
            let frame = DeviceFrame::UpdateProgress {
                request_id: "u".to_owned(),
                stage,
                progress_pct: None,
                message: None,
            };
            assert_eq!(
                serde_json::from_value::<DeviceFrame>(minimal.clone()).unwrap(),
                frame
            );
            assert_eq!(serde_json::to_value(&frame).unwrap(), minimal);

            let full = json!({
                "type": "update_progress",
                "request_id": "u",
                "stage": spelling,
                "progress_pct": 7,
                "message": "detail",
                "future_field": true,
            });
            let frame = DeviceFrame::UpdateProgress {
                request_id: "u".to_owned(),
                stage,
                progress_pct: Some(7),
                message: Some("detail".to_owned()),
            };
            assert_eq!(serde_json::from_value::<DeviceFrame>(full).unwrap(), frame);
        }
        // An unknown stage is refused, so a reader never misreports one.
        assert!(
            serde_json::from_value::<DeviceFrame>(
                json!({"type": "update_progress", "request_id": "u", "stage": "teleporting"})
            )
            .is_err()
        );
        // A missing request id or stage is refused: neither has a default.
        assert!(
            serde_json::from_value::<DeviceFrame>(
                json!({"type": "update_progress", "stage": "queued"})
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<DeviceFrame>(
                json!({"type": "update_progress", "request_id": "u"})
            )
            .is_err()
        );
    }

    #[test]
    fn apply_update_install_when_ready_defaults_false_and_is_omitted_when_false() {
        let old_wire = json!({
            "type": "apply_update",
            "request_id": "update-1",
            "target_version": "2027.1.1",
            "manifest_path": "/api/computer/update/manifest",
        });
        let decoded = serde_json::from_value::<HostFrame>(old_wire.clone()).unwrap();
        let HostFrame::ApplyUpdate {
            install_when_ready, ..
        } = &decoded
        else {
            panic!("expected ApplyUpdate");
        };
        assert!(!install_when_ready, "an absent flag defaults to false");
        assert_eq!(
            serde_json::to_value(&decoded).unwrap(),
            old_wire,
            "false omits the key so an older daemon sees the same wire bytes"
        );

        let enabled = HostFrame::ApplyUpdate {
            request_id: "update-2".to_owned(),
            target_version: "2027.1.1".to_owned(),
            target_build_id: None,
            manifest_path: "/api/computer/update/manifest".to_owned(),
            expected_sha256: None,
            desktop_feed_ticket: None,
            install_when_ready: true,
        };
        let wire = serde_json::to_value(&enabled).unwrap();
        assert_eq!(wire["install_when_ready"], true);
        assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), enabled);
    }

    #[test]
    fn hello_and_welcome_round_trip_negotiation_range_and_capabilities() {
        let hello = json!({
            "type": "hello",
            "version": CHANNEL_VERSION + 1,
            "min_version": super::MIN_SPACE_CHANNEL_VERSION,
            "computer": "computer-1",
            "workspace": "/home/me/.neha/workspace",
            "sandbox": false,
            "capabilities": [
                super::REMOTE_UPDATE_CAPABILITY,
                "future_capability",
            ],
        });
        let decoded: DeviceFrame = serde_json::from_value(hello).unwrap();
        let DeviceFrame::Hello {
            version,
            min_version,
            capabilities,
            ..
        } = &decoded
        else {
            panic!("expected Hello");
        };
        assert_eq!(*version, CHANNEL_VERSION + 1);
        assert_eq!(*min_version, Some(super::MIN_SPACE_CHANNEL_VERSION));
        assert_eq!(
            capabilities,
            &vec![
                super::REMOTE_UPDATE_CAPABILITY.to_owned(),
                "future_capability".to_owned(),
            ]
        );
        let reencoded = serde_json::to_value(&decoded).unwrap();
        assert_eq!(reencoded["min_version"], super::MIN_SPACE_CHANNEL_VERSION);
        assert_eq!(
            reencoded["capabilities"],
            json!([super::REMOTE_UPDATE_CAPABILITY, "future_capability"])
        );

        let welcome = HostFrame::Welcome {
            mode: Some(ChannelMode::Full),
            space_version: Some("2026.12.1".to_owned()),
            space_build_id: None,
            space_channel_version: Some(CHANNEL_VERSION),
            min_channel_version: Some(super::MIN_CHANNEL_VERSION),
            negotiated_channel_version: Some(CHANNEL_VERSION),
            capabilities: super::ChannelCapabilities::space_advertised(),
        };
        let encoded = serde_json::to_value(&welcome).unwrap();
        assert_eq!(encoded["negotiated_channel_version"], CHANNEL_VERSION);
        assert_eq!(
            serde_json::from_value::<HostFrame>(encoded).unwrap(),
            welcome
        );
    }
}
