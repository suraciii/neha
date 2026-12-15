//! The Computer vocabulary a Bot's loop speaks.
//!
//! A Computer is reached only through the [`ComputerRuntime`] seam: an action
//! is a value, its result is a value, and the loop never runs a shell or
//! touches a Bot's files itself. The types here are plain data and one port
//! trait, so the loop stays a pure domain crate that does not link an I/O
//! adapter. The local process runtime lives in `neha-computer`, while other
//! adapters (such as the SSH Computer) implement the seam outside the domain.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::record::ShellOutput;

/// The time a shell command may run before its process group is killed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest shell command one action accepts, in bytes.
pub const MAX_COMMAND_BYTES: usize = 64 * 1024;

/// The largest file a write action accepts, in bytes.
pub const MAX_WRITE_BYTES: usize = 64 * 1024;

/// The longest one screen action waits before it is refused, in seconds.
///
/// A screen action is a desktop interaction, not a managed process session, so
/// its wait bound is distinct from the process session's longer bound.
pub const MAX_WAIT: Duration = Duration::from_secs(25);

/// One action a Bot asks its Computer to run.
///
/// The channel's wire spelling is the Computer's own `WireAction`; this type's
/// own Serde shape is for tests and local transports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Runs a POSIX shell command in the workspace.
    Shell {
        /// The command line.
        command: String,
    },
    /// Reads a file in the workspace.
    ReadFile {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
    },
    /// Writes a file in the workspace.
    WriteFile {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
        /// The content.
        content: String,
    },
    /// Lists a directory in the workspace.
    ListFiles {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
    },
    /// Reads the Bot's screen, or touches it.
    ///
    /// A Bot on a Hosted Computer has a desktop of its own; this is how it
    /// looks at that desktop and works it. A Computer without a screen refuses
    /// the action instead of pretending.
    Screen {
        /// What to do on the screen.
        command: ScreenCommand,
    },
    /// Runs a script the Space delivered.
    ///
    /// A fenced Computer mounts the exact bytes read-only inside its sandbox
    /// and runs them; the script never lives in the Workspace.
    RunScript {
        /// The file name the script runs under: one path component.
        name: String,
        /// The script's bytes.
        content: String,
        /// The arguments passed after the script path.
        arguments: Vec<String>,
    },
}

/// How an action ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// The action did what it was asked.
    Succeeded,
    /// The action returned an error.
    Failed,
    /// The action ran past its time limit and was killed.
    TimedOut,
    /// The action's result never returned.
    Unknown,
}

/// The text an action produced, with its truncation details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// The text the Model reads.
    pub text: String,
    /// Whether bytes were dropped from the middle.
    pub truncated: bool,
    /// How many bytes were dropped.
    pub omitted_bytes: u64,
    /// Structured shell data, present for a normally returned shell command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<Box<ShellOutput>>,
}

impl ToolOutput {
    /// Builds an output that was not truncated.
    #[must_use]
    pub fn full(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            truncated: false,
            omitted_bytes: 0,
            shell: None,
        }
    }
}

/// What an action returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    /// How the action ended.
    pub status: ActionStatus,
    /// What the action printed.
    pub output: ToolOutput,
    /// The failure, when the action failed or timed out.
    pub error: Option<String>,
}

impl ActionResult {
    /// Builds a successful result.
    #[must_use]
    pub fn succeeded(output: ToolOutput) -> Self {
        Self {
            status: ActionStatus::Succeeded,
            output,
            error: None,
        }
    }

    /// Builds a failed result.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status: ActionStatus::Failed,
            output: ToolOutput::full(message.clone()),
            error: Some(message),
        }
    }
}

/// Why a File byte transfer did not finish.
///
/// An action's outcome is always a value, even when no value is possible: a
/// [`Failed`](Self::Failed) transfer was answered and the run may continue,
/// while a [`Lost`](Self::Lost) one never got its answer, so whether the bytes
/// moved is unknown and the run must stop.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ByteError {
    /// The Computer tried and refused; the run may continue.
    #[error("{0}")]
    Failed(String),
    /// The Computer did not answer within its time limit.
    #[error("{0}")]
    TimedOut(String),
    /// The answer never came back, so the outcome is unknown.
    #[error("{0}")]
    Lost(String),
}

/// The seam every Computer implementation provides.
pub trait ComputerRuntime {
    /// Runs one action.
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send;

    /// Takes the picture the last action returned, when it made one.
    ///
    /// The caller takes it once, right after the action returns. A runtime that
    /// carries no picture returns `None`.
    fn take_picture(&self) -> Option<Picture> {
        None
    }

    /// Reads a file's bytes from the workspace.
    ///
    /// [`ByteError::Lost`] means the answer never came back and whether the
    /// bytes moved is unknown; the caller must end the run.
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send;

    /// Writes bytes to a file in the workspace, creating its parent directories.
    ///
    /// [`ByteError::Lost`] means the answer never came back and whether the
    /// bytes moved is unknown; the caller must end the run.
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send;
}

/// One picture of a screen, ready to be read by a Model.
///
/// A picture's bytes are a JPEG and the coordinates a Model answers with are
/// in that picture, not in the display; [`Picture::to_screen`] converts between
/// the two. Encoding a picture is an I/O adapter's job, not this domain's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// The media type, always `image/jpeg`.
    pub media_type: &'static str,
    /// The JPEG bytes.
    pub bytes: Vec<u8>,
    /// The picture's width.
    pub width: u32,
    /// The picture's height.
    pub height: u32,
    /// The display width this picture was scaled from.
    pub display_width: u32,
    /// The display height this picture was scaled from.
    pub display_height: u32,
}

impl Picture {
    /// How many display pixels one picture pixel covers.
    #[must_use]
    pub fn scale(&self) -> f64 {
        f64::from(self.display_width) / f64::from(self.width.max(1))
    }

    /// Returns the display coordinate a picture coordinate names.
    #[must_use]
    pub fn to_screen(&self, x: u32, y: u32) -> (u16, u16) {
        map_to_display(
            (x, y),
            (self.width, self.height),
            (self.display_width, self.display_height),
        )
    }
}

/// Maps a picture coordinate to the display the picture was scaled from.
///
/// Each axis scales on its own, rounds to the nearest pixel, and is clamped
/// to the display's last pixel, so a Model that answers just past an edge
/// asks for the edge instead of nothing. Each picture dimension uses a
/// minimum divisor of one; a zero display dimension maps that axis to zero.
#[must_use]
pub fn map_to_display(point: (u32, u32), picture: (u32, u32), display: (u32, u32)) -> (u16, u16) {
    let scale_x = f64::from(display.0) / f64::from(picture.0.max(1));
    let scale_y = f64::from(display.1) / f64::from(picture.1.max(1));
    let x = (f64::from(point.0) * scale_x).round() as u32;
    let y = (f64::from(point.1) * scale_y).round() as u32;
    (
        x.min(display.0.saturating_sub(1)) as u16,
        y.min(display.1.saturating_sub(1)) as u16,
    )
}

/// One pointer action a Bot asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Pointer {
    /// Moves the pointer to a coordinate in the picture.
    Move {
        /// The picture's x coordinate.
        x: u32,
        /// The picture's y coordinate.
        y: u32,
    },
    /// Clicks a button once at a coordinate in the picture.
    Click {
        /// The picture's x coordinate.
        x: u32,
        /// The picture's y coordinate.
        y: u32,
        /// Which button: 1 is the left one, 3 the right one.
        button: u8,
        /// How many clicks.
        count: u8,
    },
    /// Drags from one coordinate in the picture to another.
    Drag {
        /// Where the drag starts, as `[x, y]` in the picture.
        from: (u32, u32),
        /// Where it ends, as `[x, y]` in the picture.
        to: (u32, u32),
    },
    /// Presses a button at a coordinate in the picture and keeps it down.
    Press {
        /// The picture's x coordinate.
        x: u32,
        /// The picture's y coordinate.
        y: u32,
        /// Which button: 1 is the left one, 3 the right one.
        button: u8,
    },
    /// Releases a button held down.
    Release {
        /// Which button: 1 is the left one, 3 the right one.
        button: u8,
    },
    /// Scrolls at a coordinate in the picture.
    Scroll {
        /// The picture's x coordinate.
        x: u32,
        /// The picture's y coordinate.
        y: u32,
        /// How far up (negative) or down (positive).
        delta: i32,
    },
}

/// One action on a Bot's screen.
///
/// A Bot reads a picture, then names a coordinate in it; the Computer maps that
/// coordinate to the display. Nothing here reaches the desktop without an
/// action, which is what keeps every click recorded and approved.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScreenCommand {
    /// Lists targetable application windows on the Local Computer.
    AppWindows,
    /// Reads the accessibility tree of one window from the inventory.
    AppSnapshot { window: String },
    /// Invokes one control from the Bot's latest window snapshot.
    AppClick { target: String },
    /// Types into one control from the Bot's latest snapshot.
    AppType { target: String, text: String },
    /// Types a Vault secret into one control from the Bot's latest snapshot
    /// without echoing its text or length.
    AppTypeSecret { target: String, text: String },
    /// Replaces the value of a target control.
    AppSetValue { target: String, value: String },
    /// Scrolls a target control in its own window.
    AppScroll {
        target: String,
        direction: ScrollDirection,
        amount: u8,
    },
    /// Reads the screen as the JPEG a Model reads.
    Screenshot,
    /// Moves the pointer, clicks it, drags it, or scrolls.
    Pointer {
        /// What the pointer does.
        pointer: Pointer,
    },
    /// Types text.
    Type {
        /// The text to type.
        text: String,
    },
    /// Types a Vault secret without echoing its text or length.
    TypeSecret {
        /// The unsealed text to type.
        text: String,
    },
    /// Presses a key chord, such as `ctrl+l` or `Enter`.
    Key {
        /// The chord: names joined by `+`, the last one tapped.
        keys: String,
    },
    /// Reports where the pointer is, in display coordinates.
    CursorPosition,
    /// Waits before the next action.
    Wait {
        /// How long to wait.
        ms: u64,
    },
}

impl std::fmt::Debug for ScreenCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AppWindows => f.write_str("AppWindows"),
            Self::AppSnapshot { window } => f
                .debug_struct("AppSnapshot")
                .field("window", window)
                .finish(),
            Self::AppClick { target } => {
                f.debug_struct("AppClick").field("target", target).finish()
            }
            Self::AppType { target, text } => f
                .debug_struct("AppType")
                .field("target", target)
                .field("text", text)
                .finish(),
            Self::AppTypeSecret { target, .. } => f
                .debug_struct("AppTypeSecret")
                .field("target", target)
                .field("text", &"[redacted]")
                .finish(),
            Self::AppSetValue { target, value } => f
                .debug_struct("AppSetValue")
                .field("target", target)
                .field("value", value)
                .finish(),
            Self::AppScroll {
                target,
                direction,
                amount,
            } => f
                .debug_struct("AppScroll")
                .field("target", target)
                .field("direction", direction)
                .field("amount", amount)
                .finish(),
            Self::Screenshot => f.write_str("Screenshot"),
            Self::Pointer { pointer } => {
                f.debug_struct("Pointer").field("pointer", pointer).finish()
            }
            Self::Type { text } => f.debug_struct("Type").field("text", text).finish(),
            Self::TypeSecret { .. } => f
                .debug_struct("TypeSecret")
                .field("text", &"[redacted]")
                .finish(),
            Self::Key { keys } => f.debug_struct("Key").field("keys", keys).finish(),
            Self::CursorPosition => f.write_str("CursorPosition"),
            Self::Wait { ms } => f.debug_struct("Wait").field("ms", ms).finish(),
        }
    }
}

/// The accessibility scroll direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl ScreenCommand {
    /// Whether this operation uses Local application targeting.
    #[must_use]
    pub fn is_app(&self) -> bool {
        matches!(
            self,
            Self::AppWindows
                | Self::AppSnapshot { .. }
                | Self::AppClick { .. }
                | Self::AppType { .. }
                | Self::AppTypeSecret { .. }
                | Self::AppSetValue { .. }
                | Self::AppScroll { .. }
        )
    }
    /// Whether this action changes the screen's keyboard or mouse.
    ///
    /// Only such an action depends on the picture the Model decided from, so
    /// only it is refused when the screen changed hands since that decision.
    /// A screenshot, a pointer reading, and a wait change nothing and stay
    /// available to a run that must look again.
    #[must_use]
    pub fn is_input(&self) -> bool {
        matches!(
            self,
            Self::Pointer { .. }
                | Self::Type { .. }
                | Self::TypeSecret { .. }
                | Self::Key { .. }
                | Self::AppClick { .. }
                | Self::AppType { .. }
                | Self::AppTypeSecret { .. }
                | Self::AppSetValue { .. }
                | Self::AppScroll { .. }
        )
    }
}

/// How a process read renders its answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessReadView {
    /// The raw output streams, read by cursor.
    #[default]
    Stream,
    /// The rendered terminal screen as logical lines.
    ///
    /// Only a terminal session has a screen. A read of a pipe session that
    /// asks for one is refused with a message that names the stream view.
    Screen,
}

impl ProcessReadView {
    /// Whether this view answers the raw streams.
    #[must_use]
    pub const fn is_stream(&self) -> bool {
        matches!(self, Self::Stream)
    }
}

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

/// What an older Local Computer let a Bot read and refused, as its greeting
/// reported it.
///
/// A Local daemon runs natively and reports none. This type stays so a Space
/// still decodes a version 18 greeting and a record that stored its answer;
/// the Local approval decision no longer reads it.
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

/// One managed process tool call, as the loop parses it.
///
/// A Space turns this into the matching Computer channel frame; a Computer
/// under the Space's own process serves it directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessCall {
    /// Starts a session.
    Start {
        /// The command line to run.
        command: String,
        /// Optional working directory, resolved within authorized roots.
        cwd: Option<String>,
        /// Whether the session gets a terminal.
        pty: bool,
        /// How long the answer waits for the first output, in milliseconds.
        wait_ms: u64,
        /// Whether this session outlives its Run.
        background: bool,
        /// The display label a background session carries.
        label: Option<String>,
        /// Whether the Space is woken when this background session exits.
        notify_on_exit: bool,
        /// Arm a one-shot silence watch for this many seconds; zero is none.
        watch_idle_secs: Option<u32>,
        /// The longest that watch may stay armed, in seconds.
        watch_max_secs: Option<u32>,
    },
    /// Reads a session's output by cursor.
    Read {
        /// The session to read.
        session: String,
        /// The first stdout byte the caller has not seen.
        stdout_cursor: u64,
        /// The first stderr byte the caller has not seen.
        stderr_cursor: u64,
        /// How long the answer may wait for output or exit, in milliseconds.
        wait_ms: u64,
        /// Whether to wait until the process exits (or `wait_ms` expires).
        wait_for_exit: bool,
        /// Whether to answer the raw streams or the rendered screen.
        view: ProcessReadView,
        /// Rearm or spend a one-shot silence watch; zero disarms it.
        watch_idle_secs: Option<u32>,
    },
    /// Writes text, or one signal, into a session.
    Write {
        /// The session to write to.
        session: String,
        /// The text to deliver, when this write delivers text.
        input: Option<String>,
        /// The signal to deliver, when this write delivers one.
        signal: Option<ProcessSignal>,
        /// Rearm or spend a one-shot silence watch; zero disarms it.
        watch_idle_secs: Option<u32>,
    },
    /// Stops one session.
    Stop {
        /// The session to stop.
        session: String,
    },
    /// Lists this Run's sessions.
    List,
}

/// One stream's increment for one read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    /// The first byte this chunk answers from.
    pub cursor: u64,
    /// The first byte a later read resumes from.
    pub next_cursor: u64,
    /// The bytes themselves, as text.
    pub text: String,
    /// How many bytes between `cursor` and the retained output were lost.
    pub lost_bytes: u64,
    /// Whether this answer reaches the stream's end: its write side is closed
    /// and no byte beyond `next_cursor` is still held for a later read.
    ///
    /// A process that ended can still have pages of unread output, so this is
    /// the only signal a reader may treat as "no more output can arrive". A
    /// withheld tail is only safe to answer once it is true.
    #[serde(default)]
    pub at_end: bool,
}

/// One terminal screen as a read renders it.
///
/// The content is the screen's text as logical lines: soft-wrapped rows are
/// joined, trailing blanks are trimmed per hard line, and the whole answer is
/// bounded like a stream read. `hash` covers only that text, so a cursor blink
/// or a window title cannot make an idle terminal look busy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessScreen {
    /// The screen's width in cells.
    pub columns: u16,
    /// The screen's height in rows.
    pub rows: u16,
    /// The zero-based row the cursor sits on.
    pub cursor_row: u16,
    /// The zero-based column the cursor sits on.
    pub cursor_col: u16,
    /// The rendered logical lines, at most the process read byte bound.
    pub content: String,
    /// A hash of `content` alone.
    pub hash: u64,
}

/// What one session start, read, write, or stop answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessReply {
    /// The session this answer is about.
    pub session: String,
    /// The stdout increment, when this answer has one.
    pub stdout: Chunk,
    /// The stderr increment, when this answer has one.
    pub stderr: Chunk,
    /// Whether the session's process has ended.
    pub exited: bool,
    /// The exit code, when the process exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The signal that ended the process, on a platform that reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Whether the session really runs on a terminal.
    pub pty: bool,
    /// The rendered terminal screen, when this answer is a screen read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<ProcessScreen>,
    /// How many bytes a write delivered.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub written: usize,
    /// A platform note the tool result reads, such as a pipe fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The generation of the silence watch this answer armed, when it armed
    /// one. The Space records it, so a late fired frame for an older watch
    /// cannot disarm a newer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_id: Option<u64>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}
