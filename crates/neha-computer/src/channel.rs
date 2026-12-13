//! The wire protocol between a Space and a real Computer.
//!
//! One frame is one JSON object. A Space accepts [`CHANNEL_VERSION`] and the
//! preceding version, and both ends refuse a frame larger than
//! [`MAX_CHANNEL_FRAME_BYTES`]. A field that
//! carries bytes holds them as base64 in the URL-safe alphabet without
//! padding (RFC 4648 §5), so a frame stays plain JSON text.
//!
//! The Space sends [`HostFrame`] and the Computer sends [`DeviceFrame`]. An
//! action is a [`WireAction`], the wire spelling of [`Action`]; [`HostFrame`]
//! never carries the domain type, and [`ToolOutput`] and [`ActionStatus`] are
//! shared verbatim.

use serde::{Deserialize, Serialize};

use crate::action::{Action, ActionStatus, ToolOutput};
use neha::folder::PathStyle;

/// The protocol version both ends speak.
///
/// Version 6 is the first version with screen actions. Version 7 is the first
/// with a viewer's control of a screen: the Space tells the Computer which
/// session holds the keyboard and mouse, and forwards that session's input.
/// Version 8 adds the screen's held lease: a screen inside its reconnect grace
/// keeps its desktop up and its Bot's screen actions paused. Version 9 adds the
/// screen's control generation: the Space states it with every control notice,
/// and a screen-input action carries the decision it was chosen from so the
/// Computer refuses one the screen moved past. Version 10 declares the target
/// Computer's path style and whether it serves a named working directory.
/// Version 11 declares screen capability and platform permission observations.
/// Version 12 adds [`HostFrame::Cancel`] so the Space can end a queued or
/// running action or file transfer when a caller stops waiting instead of
/// blocking later requests. Version 13 adds [`HostFrame::Action::secret_files`]
/// so a multi-line credential travels to the action's sandbox as a private
/// file: the Computer writes each pair to a `0600` file and sets its variable
/// to that path. A Space accepts version 13 and version 12 during a rolling
/// upgrade, sends no `Cancel` frame to a version 11 Computer, and sends no
/// secret file to one either. Version 14 adds the managed process and PTY
/// session frames: the Space starts one, reads its output by cursor, writes its
/// input, stops it, lists the sessions of a Run, and ends a whole Run's
/// sessions. A Space accepts version 14 and version 13 during a rolling
/// upgrade and never sends a process frame to a version 13 Computer.
/// Version 15 adds `AccessFrame::cli_bridges`: the owner's symbolic
/// coding-agent login presets, which the Computer stages into each shell and
/// process session from its own machine's files without ever mounting a login
/// directory. A Space accepts version 15 and version 14 during a rolling
/// upgrade and sends no bridges to a version 14 Computer.
/// Version 16 adds `ScreenCommand::TypeSecret` and `ScreenCommand::AppTypeSecret`
/// so a Space can blindly type a sealed Vault value into a Hosted screen or
/// Local application control without returning its text or length. A Space
/// accepts version 16 and version 15 during a rolling upgrade and sends neither
/// secret screen command to a version 15 Computer.
pub const CHANNEL_VERSION: u32 = 16;

/// The channel version that first carries [`HostFrame::Cancel`].
///
/// Cancel was introduced in channel version 12, so a version 12 Computer must
/// still receive it: a Space's frame gate uses this number, not
/// [`CHANNEL_VERSION`], so the next bump does not start dropping a
/// cancellation the peer already understands.
pub const CANCEL_VERSION: u32 = 12;

/// The channel version that first carries [`HostFrame::Action::secret_files`].
///
/// A Space sends none to a Computer that speaks an older version. This stays
/// its own number so the next bump does not start stripping a credential from
/// a Computer that already understands it.
pub const SECRET_FILES_VERSION: u32 = 13;

/// The channel version that first carries the managed process session frames.
///
/// A Space sends no `Process*` frame to a Computer that speaks an older
/// version: that daemon would refuse the unknown frame and drop the whole
/// channel. This stays its own number so the next bump does not start dropping
/// a process frame a Computer already understands.
pub const PROCESS_VERSION: u32 = 14;

/// The channel version that first carries [`AccessFrame::cli_bridges`].
///
/// A Space sends none to a Computer that speaks an older version. This stays
/// its own number so the next bump does not start stripping a bridge from a
/// Computer that already understands it.
pub const CLI_BRIDGES_VERSION: u32 = 15;

/// The channel version that first carries `ScreenCommand::TypeSecret` and
/// `ScreenCommand::AppTypeSecret`.
///
/// A Space sends neither to a Computer that speaks an older version: that
/// daemon would reject the unknown screen command variant.
pub const SECRET_SCREEN_VERSION: u32 = 16;

pub use neha::record::PlatformPermission;

/// A signal one process session write delivers instead of text input.
///
/// A terminal session sends the control character the terminal already uses
/// for the signal; a pipe session signals the process group directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSignal {
    /// Interrupt whatever the session runs now.
    Interrupt,
    /// Deliver end-of-file to the session's input.
    Eof,
}

/// The largest frame either end accepts, 64 MiB.
pub const MAX_CHANNEL_FRAME_BYTES: usize = 64 * 1024 * 1024;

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

/// The file access a Bot has on its Computer.
///
/// `write_roots` are extra folders the owner granted for reading and writing,
/// and `read_roots` are folders granted for reading alone; the Bot's own folder
/// is always writable. A granted Bot reads only its Workspace, those folders,
/// a selected toolchain, and the system's runtime environment. A full-access
/// Bot runs without either fence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessFrame {
    /// Writes anything the machine user can write; the shell is not fenced.
    #[serde(default)]
    pub full_access: bool,
    /// Extra folders the owner granted for reading and writing, as absolute
    /// paths.
    #[serde(default)]
    pub write_roots: Vec<String>,
    /// Extra folders the owner granted for reading only, as absolute paths.
    ///
    /// A read-only grant lets a Bot list and read a folder without letting it
    /// write there. The Computer refuses one that names its own configuration
    /// or a user-sensitive path. A Space that predates the field sends none.
    #[serde(default)]
    pub read_roots: Vec<String>,
    /// The Bot's current persistent folder grants on this Computer. Every
    /// Local Action carries the complete list, including an empty list after
    /// revocation, so the daemon can tell a standing grant from a one-off
    /// answer. An absent list makes no statement about persistent grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_grants: Option<Vec<String>>,
    /// The Bot's current persistent read-only grants on this Computer.
    ///
    /// Every Local Action carries the complete list so a revoked read-only
    /// folder loses its shell mount and its access-control entry. An absent
    /// list makes no statement about persistent read-only grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_read_grants: Option<Vec<String>>,
    /// The coding-agent CLI login presets this Bot may use here.
    ///
    /// Each preset names one installed CLI, never a host path: the Computer
    /// reads that CLI's one minimal auth file from its own machine and stages
    /// a private copy for the shell. A Space that speaks an older channel
    /// version sends none, and an older Computer ignores the field.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub cli_bridges: std::collections::BTreeSet<neha::surface::CliBridge>,
}

impl AccessFrame {
    fn is_default(&self) -> bool {
        !self.full_access
            && self.write_roots.is_empty()
            && self.read_roots.is_empty()
            && self.current_grants.is_none()
            && self.current_read_grants.is_none()
            && self.cli_bridges.is_empty()
    }
}

/// A frame the Space sends to a Computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostFrame {
    /// Acknowledges the greeting.
    ///
    /// The Space sends it only after it accepted the Hello and registered the
    /// channel, so a daemon that receives it knows the connection is usable.
    Welcome,
    /// Requests a fresh observation of the machine's desktop permissions.
    QueryPermissions,
    /// Runs one tool action in the Bot's folder.
    Action {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose folder the action uses.
        bot: String,
        /// The action to run.
        action: WireAction,
        /// The directory this run works in; absent means the Bot's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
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
        /// The path to read.
        path: String,
        /// The directory this run works in; absent means the Bot's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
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
        /// The path to write.
        path: String,
        /// The bytes, as URL-safe base64 without padding.
        bytes: String,
        /// The owner-granted write access this run carries. The delivery
        /// itself stays inside the Bot's folder: the Computer only uses the
        /// frame to open a full-access Bot's runtime without the fence's
        /// sandbox machinery.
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
        #[serde(default)]
        stdout_cursor: u64,
        /// The first stderr byte the caller has not seen.
        #[serde(default)]
        stderr_cursor: u64,
        /// How long the answer may wait for output or the session's end.
        #[serde(default)]
        wait_ms: u64,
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
    },
    /// Lists the sessions one Run owns on this Computer.
    ProcessList {
        /// The id the Space assigned this request.
        id: u64,
        /// The Bot whose sessions these are.
        bot: String,
        /// The Run whose sessions these are.
        run: String,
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
    /// Cancels an action or file transfer the Space stopped waiting for.
    ///
    /// The Computer drops the matching queued frame or ends the running action
    /// and sends no result for it. An unknown or already finished id is
    /// ignored.
    Cancel {
        /// The id the Space assigned the request to cancel.
        id: u64,
    },
    /// Keeps the connection alive.
    Ping,
}

impl HostFrame {
    /// Returns the request id carried by an action or file transfer frame.
    #[must_use]
    pub fn request_id(&self) -> Option<u64> {
        match self {
            Self::Action { id, .. }
            | Self::Read { id, .. }
            | Self::Write { id, .. }
            | Self::ProcessStart { id, .. }
            | Self::ProcessRead { id, .. }
            | Self::ProcessWrite { id, .. }
            | Self::ProcessStop { id, .. }
            | Self::ProcessList { id, .. } => Some(*id),
            Self::Welcome
            | Self::QueryPermissions
            | Self::Cancel { .. }
            | Self::ProcessStopRun { .. }
            | Self::ScreenOpen { .. }
            | Self::ScreenClose { .. }
            | Self::ControlMode { .. }
            | Self::Control { .. }
            | Self::Ping => None,
        }
    }
}

/// One keyboard or mouse event a viewer sends while holding control.
///
/// Coordinates are the display's own, not a picture's: a viewer maps its
/// canvas to the display before it sends the point, so the Computer injects
/// exactly the point it is told. The Space forwards these event by event and
/// never changes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
        delta: i32,
    },
    /// Presses or releases a key named by its X keysym.
    Key {
        /// The keysym of the key.
        keysym: u32,
        /// Whether the key goes down.
        pressed: bool,
    },
}

/// One picture a screenshot result carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePicture {
    /// The media type, such as `image/jpeg`.
    pub media_type: String,
    /// The bytes, as URL-safe base64 without padding.
    pub bytes: String,
    /// The picture's width.
    pub width: u32,
    /// The picture's height.
    pub height: u32,
    /// The display width this picture was scaled from.
    pub display_width: u32,
    /// The display height this picture was scaled from.
    pub display_height: u32,
}

/// What a granted Local Computer lets a Bot read and refuses, as its greeting
/// reports it.
///
/// The Space uses this to ask before a file tool reaches a folder the machine
/// does not already allow, and to refuse a protected path without a card. A
/// Computer that reads the whole machine, or a greeting written before the
/// field existed, reports none, and then the daemon's own fence decides with
/// no card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadIsolationReport {
    /// The Computer Workspace root; the Bot's own folder sits directly under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The machine user's home, which is not readable without a grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Pure toolchain roots readable without a grant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolchain: Vec<String>,
    /// System runtime roots readable without a grant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system: Vec<String>,
    /// Paths no grant reaches: the Computer's own configuration and the
    /// user-sensitive stores. A read of one is refused without a card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied: Vec<String>,
    /// Whether this machine's file system folds ASCII case in path comparison.
    ///
    /// macOS APFS and Windows NTFS name one directory under either spelling.
    /// The Space must compare the roots above the same way, or a read of
    /// `~/.SSH/id_ed25519` would raise a card for a path the machine refuses
    /// (macOS) or a grant the machine already allows (Windows).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub case_insensitive: bool,
}

impl ReadIsolationReport {
    /// Whether this report states anything the Space can judge.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.workspace.is_none()
            && self.home.is_none()
            && self.toolchain.is_empty()
            && self.system.is_empty()
            && self.denied.is_empty()
            && !self.case_insensitive
    }
}

/// A frame a Computer sends to the Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeviceFrame {
    /// Opens the channel and names this Computer and its workspace.
    Hello {
        /// The protocol version this Computer speaks.
        version: u32,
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_local_control: bool,
        /// Whether this channel accepts Local application-targeted actions.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_app_control: bool,
        /// What this granted machine lets a Bot read and refuses, when it
        /// declares a read allowlist. An older daemon reads the whole machine
        /// and reports none. Boxed so the greeting does not enlarge every
        /// channel event that carries it.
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
    },
    /// Replaces this channel's permission observations after a query.
    Permissions {
        /// The complete current list, including an empty list.
        permissions: Vec<PlatformPermission>,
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
    /// Reports that a screen session ended.
    ScreenStopped {
        /// The session that ended.
        session: String,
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
    },
    /// Answers [`HostFrame::Ping`].
    Pong,
}

/// An action's wire spelling, one-to-one with [`Action`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAction {
    /// Runs a POSIX shell command in the Bot's folder.
    Shell {
        /// The command line.
        command: String,
    },
    /// Reads a file.
    ReadFile {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
    },
    /// Writes a file.
    WriteFile {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
        /// The content.
        content: String,
    },
    /// Lists a directory.
    ListFiles {
        /// The path, relative to the Bot's folder or absolute.
        path: String,
    },
    /// Reads the Bot's screen, or touches it.
    Screen {
        /// What to do on the screen.
        command: crate::screen_driver::ScreenCommand,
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
}

impl From<Action> for WireAction {
    fn from(action: Action) -> Self {
        match action {
            Action::Shell { command } => Self::Shell { command },
            Action::ReadFile { path } => Self::ReadFile { path },
            Action::WriteFile { path, content } => Self::WriteFile { path, content },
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
        }
    }
}

impl From<WireAction> for Action {
    fn from(action: WireAction) -> Self {
        match action {
            WireAction::Shell { command } => Self::Shell { command },
            WireAction::ReadFile { path } => Self::ReadFile { path },
            WireAction::WriteFile { path, content } => Self::WriteFile { path, content },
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
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        CANCEL_VERSION, CHANNEL_VERSION, CLI_BRIDGES_VERSION, ControlEvent, DeviceFrame, HostFrame,
        MAX_CHANNEL_FRAME_BYTES, PROCESS_VERSION, ProcessSignal, SECRET_SCREEN_VERSION, WireAction,
        WirePicture,
    };
    use crate::action::{Action, ActionResult, ActionStatus, ToolOutput};

    fn output() -> ToolOutput {
        ToolOutput::full("done")
    }

    #[test]
    fn the_channel_is_pinned_to_version_sixteen_and_a_64_mib_frame() {
        assert_eq!(CHANNEL_VERSION, 16);
        assert_eq!(CANCEL_VERSION, 12);
        assert_eq!(PROCESS_VERSION, 14);
        assert_eq!(CLI_BRIDGES_VERSION, 15);
        assert_eq!(SECRET_SCREEN_VERSION, 16);
        const { assert!(CANCEL_VERSION < CHANNEL_VERSION) };
        const { assert!(PROCESS_VERSION <= CHANNEL_VERSION) };
        const { assert!(SECRET_SCREEN_VERSION <= CHANNEL_VERSION) };
        assert_eq!(MAX_CHANNEL_FRAME_BYTES, 64 * 1024 * 1024);
    }

    #[test]
    fn secret_screen_commands_redact_their_text_in_debug() {
        let hosted = crate::screen_driver::ScreenCommand::TypeSecret {
            text: "super-secret-password".to_owned(),
        };
        let local = crate::screen_driver::ScreenCommand::AppTypeSecret {
            target: "w1:r2".to_owned(),
            text: "another-secret-otp".to_owned(),
        };
        assert!(!format!("{hosted:?}").contains("super-secret-password"));
        assert!(!format!("{local:?}").contains("another-secret-otp"));
        assert!(hosted.is_input());
        assert!(!hosted.is_app());
        assert!(local.is_input());
        assert!(local.is_app());
    }

    #[test]
    fn every_host_frame_round_trips_as_its_pinned_json() {
        let cases = [
            (HostFrame::Welcome, json!({"type": "welcome"})),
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
                    id: 7,
                    bot: "bot-1".to_owned(),
                    action: WireAction::Shell {
                        command: "pwd".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,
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
                    id: 17,
                    bot: "bot-1".to_owned(),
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
                    id: 8,
                    bot: "bot-1".to_owned(),
                    action: WireAction::ReadFile {
                        path: "notes.txt".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,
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
                    id: 9,
                    bot: "bot-1".to_owned(),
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
                    id: 10,
                    bot: "bot-1".to_owned(),
                    action: WireAction::ListFiles {
                        path: ".".to_owned(),
                    },
                    working_dir: None,
                    access: super::AccessFrame::default(),
                    env: Vec::new(),
                    secret_files: Vec::new(),
                    traceparent: None,
                    screen_generation: None,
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
                    id: 15,
                    bot: "bot-1".to_owned(),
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
                    id: 16,
                    bot: "bot-1".to_owned(),
                    action: WireAction::Screen {
                        command: crate::screen_driver::ScreenCommand::Pointer {
                            pointer: crate::screen_driver::Pointer::Click {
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
                    path: "/home/me/report.pdf".to_owned(),
                    working_dir: None,
                    access: super::AccessFrame::default(),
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
                    path: "/home/me/.config/neha/session".to_owned(),
                    working_dir: None,
                    access: super::AccessFrame {
                        current_grants: None,
                        current_read_grants: None,
                        full_access: true,
                        write_roots: Vec::new(),
                        read_roots: Vec::new(),
                        cli_bridges: Default::default(),
                    },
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
                    path: "out/report.bin".to_owned(),
                    bytes: "aGVsbG8".to_owned(),
                    access: super::AccessFrame::default(),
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
                    path: "out/report.bin".to_owned(),
                    bytes: "aGVsbG8".to_owned(),
                    access: super::AccessFrame {
                        current_grants: None,
                        current_read_grants: None,
                        full_access: false,
                        write_roots: vec!["/data/shared".to_owned()],
                        read_roots: Vec::new(),
                        cli_bridges: Default::default(),
                    },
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
                    event: ControlEvent::Wheel { delta: -3 },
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
                    id: 21,
                    bot: "bot-1".to_owned(),
                    action: WireAction::Screen {
                        command: crate::screen_driver::ScreenCommand::Pointer {
                            pointer: crate::screen_driver::Pointer::Click {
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
                    id: 31,
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                    command: "npm run dev".to_owned(),
                    pty: true,
                    working_dir: Some("/data/app".to_owned()),
                    access: super::AccessFrame::default(),
                    env: vec![("TERM".to_owned(), "xterm-256color".to_owned())],
                    secret_files: Vec::new(),
                    wait_ms: 250,
                },
                json!({
                    "type": "process_start",
                    "id": 31,
                    "bot": "bot-1",
                    "run": "run-1",
                    "command": "npm run dev",
                    "pty": true,
                    "working_dir": "/data/app",
                    "env": [["TERM", "xterm-256color"]],
                    "wait_ms": 250,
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
                },
                json!({
                    "type": "process_read",
                    "id": 32,
                    "bot": "bot-1",
                    "run": "run-1",
                    "session": "session-1",
                    "stdout_cursor": 40,
                    "stderr_cursor": 0,
                    "wait_ms": 1000,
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
                },
                json!({
                    "type": "process_list",
                    "id": 36,
                    "bot": "bot-1",
                    "run": "run-1",
                }),
            ),
            (
                HostFrame::ProcessStopRun {
                    bot: "bot-1".to_owned(),
                    run: "run-1".to_owned(),
                },
                json!({ "type": "process_stop_run", "bot": "bot-1", "run": "run-1" }),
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
                    permissions: vec![],
                    read_isolation: None,
                    origin: None,
                    connection: None,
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
                }),
            ),
            (
                DeviceFrame::Result {
                    id: 7,
                    status: ActionStatus::Succeeded,
                    output: output(),
                    picture: None,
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
                DeviceFrame::ScreenStopped {
                    session: "session-1".to_owned(),
                },
                json!({ "type": "screen_stopped", "session": "session-1" }),
            ),
            (DeviceFrame::Pong, json!({ "type": "pong" })),
            (
                DeviceFrame::Permissions {
                    permissions: vec![],
                },
                json!({"type":"permissions", "permissions":[]}),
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
    fn an_action_frame_round_trips_its_trace_context() {
        let traceparent = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let frame = HostFrame::Action {
            id: 1,
            bot: "bot-1".to_owned(),
            action: WireAction::Shell {
                command: "pwd".to_owned(),
            },
            working_dir: None,
            access: super::AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: Some(traceparent.to_owned()),
            screen_generation: None,
        };
        let json = serde_json::to_value(&frame).unwrap();
        assert_eq!(json["traceparent"], traceparent);
        assert_eq!(serde_json::from_value::<HostFrame>(json).unwrap(), frame);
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
                    cli_bridges: _,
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
                    cli_bridges: _,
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
                ..
            }
        ));
    }

    #[test]
    fn a_frame_with_an_unknown_type_or_kind_is_refused() {
        assert!(serde_json::from_value::<HostFrame>(json!({ "type": "reboot" })).is_err());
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
            "a control event is one of the four a viewer sends"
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
            },
            Action::WriteFile {
                path: "notes.txt".to_owned(),
                content: "hello".to_owned(),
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
    fn actions_and_results_round_trip_through_serde() {
        let action = Action::WriteFile {
            path: "notes.txt".to_owned(),
            content: "hello".to_owned(),
        };
        let json = serde_json::to_string(&action).unwrap();
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), action);

        let result = ActionResult {
            status: ActionStatus::Succeeded,
            output: output(),
            error: None,
        };
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(serde_json::from_str::<ActionResult>(&json).unwrap(), result);
    }
}
