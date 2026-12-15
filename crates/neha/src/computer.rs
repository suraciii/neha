//! The Computer vocabulary a Bot's loop speaks.
//!
//! A Computer is reached only through the [`ComputerRuntime`] seam: an action
//! is a value, its result is a value, and the loop never runs a shell or
//! touches a Bot's files itself. The types here are plain data and one port
//! trait, so the loop stays a pure domain crate that does not link an I/O
//! adapter. The local process runtime lives in `neha-computer`, while other
//! adapters (such as the SSH Computer) implement the seam outside the domain.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::record::ShellOutput;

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

/// The most characters one `type` or `type_secret` action types into a screen.
///
/// The Vault's blind typing and the loop's own screen action share this bound,
/// so a value the Vault resolves can never exceed what the Computer accepts.
pub const MAX_TYPE_CHARS: usize = 2000;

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

/// How many bytes of the beginning an output keeps.
pub const HEAD_BYTES: usize = 8 * 1024;
/// How many bytes of the end an output keeps.
pub const TAIL_BYTES: usize = 24 * 1024;
/// The largest file one read returns whole; a larger file keeps a head and tail.
pub const MAX_READ_BYTES: usize = 8 * 1024 * 1024;
/// How many complete stdout bytes a shell result carries to the Space.
const MAX_SHELL_STDOUT_BYTES: usize = 1024 * 1024;

/// Keeps a bounded head and tail, naming the bytes in between.
#[must_use]
pub fn truncate(text: String) -> ToolOutput {
    let bytes = text.as_bytes();
    if bytes.len() <= HEAD_BYTES + TAIL_BYTES {
        return ToolOutput::full(text);
    }
    let head_end = floor_boundary(&text, HEAD_BYTES);
    let tail_start = ceil_boundary(&text, bytes.len() - TAIL_BYTES);
    let omitted = tail_start - head_end;
    let mut output = String::with_capacity(HEAD_BYTES + TAIL_BYTES + 64);
    output.push_str(&text[..head_end]);
    output.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
    output.push_str(&text[tail_start..]);

    ToolOutput {
        text: output,
        truncated: true,
        omitted_bytes: omitted as u64,
        shell: None,
    }
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// One shell stream's bounded head and tail.
///
/// Bytes are pushed as the stream delivers them, so a runtime that reads a
/// pipe and one that reads a connection collect the same value.
#[derive(Default)]
pub struct ShellStream {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
    /// The complete stream, while it still fits the Space's redaction budget.
    raw: Vec<u8>,
    raw_complete: bool,
}

impl ShellStream {
    /// Starts an empty stream.
    #[must_use]
    pub fn new() -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
            raw: Vec::new(),
            raw_complete: true,
        }
    }

    /// Adds the bytes one read delivered.
    pub fn push(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        if self.raw_complete {
            if self.raw.len().saturating_add(bytes.len()) > MAX_SHELL_STDOUT_BYTES {
                self.raw_complete = false;
                self.raw.clear();
            } else {
                self.raw.extend_from_slice(bytes);
            }
        }
        let mut rest = bytes;
        if self.head.len() < HEAD_BYTES {
            let room = HEAD_BYTES - self.head.len();
            let take = rest.len().min(room);
            self.head.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        for byte in rest {
            if self.tail.len() == TAIL_BYTES {
                self.tail.pop_front();
            }
            self.tail.push_back(*byte);
        }
    }

    /// How many bytes the stream held.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.total
    }

    fn full(&self) -> Vec<u8> {
        let mut bytes = self.head.clone();
        bytes.extend(self.tail.iter().copied());
        bytes
    }

    fn raw(&self) -> &[u8] {
        &self.raw
    }

    fn prefix(&self, length: usize) -> Vec<u8> {
        let length = length.min(self.total as usize).min(self.head.len());
        self.head[..length].to_vec()
    }

    fn suffix(&self, length: usize) -> Vec<u8> {
        // The tail is the only retained part a suffix may come from. Reaching
        // into the head would repeat bytes the head block already answered,
        // and a scrubbed tail can be shorter than the requested budget.
        let length = length.min(self.tail.len());
        self.tail
            .iter()
            .skip(self.tail.len() - length)
            .copied()
            .collect()
    }
}

/// How a shell command ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShellExit {
    /// The command exited with this code.
    Code(i32),
    /// This machine killed the command with a numbered Unix signal.
    Signal {
        /// The signal number.
        number: i32,
        /// The signal's common name.
        name: &'static str,
    },
    /// The remote side killed the command and named only the signal.
    NamedSignal(String),
    /// The command ended and reported no status.
    #[default]
    Missing,
}

impl ShellExit {
    /// Reads the exit of a finished local process.
    #[must_use]
    pub fn from_status(status: &std::process::ExitStatus) -> Self {
        if let Some(code) = status.code() {
            return Self::Code(code);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;

            if let Some(signal) = status.signal() {
                return Self::Signal {
                    number: signal,
                    name: signal_name(signal),
                };
            }
        }
        Self::Missing
    }

    /// The exit code when the command exited normally.
    #[must_use]
    pub fn code(&self) -> Option<i32> {
        match self {
            Self::Code(code) => Some(*code),
            Self::Signal { .. } | Self::NamedSignal(_) | Self::Missing => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Code(code) => code.to_string(),
            Self::Signal { number, name } => {
                format!("none (killed by signal {number} / {name})")
            }
            Self::NamedSignal(name) => format!("none (killed by signal {name})"),
            Self::Missing => "none".to_owned(),
        }
    }
}

/// What one shell execution reported about its exit and its streams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellOutcome {
    /// The command's exit.
    pub exit: ShellExit,
    /// Whether the command ran past its time limit.
    pub timed_out: bool,
    /// Whether stdout could not be drained.
    pub stdout_lost: bool,
    /// Whether either stream could not be drained.
    pub drain_lost: bool,
}

/// Renders the bounded output of one shell execution.
///
/// The text is the same for every runtime: a timed-out sentence, the exit, a
/// drain note, and the stdout and stderr blocks under one shared budget.
#[must_use]
pub fn render_shell(
    stdout: &ShellStream,
    stderr: &ShellStream,
    outcome: &ShellOutcome,
    timeout: Duration,
) -> ToolOutput {
    let exit = &outcome.exit;
    let timed_out = outcome.timed_out;
    let stdout_lost = outcome.stdout_lost;
    let drain_lost = outcome.drain_lost;
    let exit_code = exit.code();
    let shell =
        (!timed_out && !stdout_lost && stdout.raw_complete && exit_code.is_some()).then(|| {
            Box::new(ShellOutput {
                exit_code,
                // The Space redacts the complete stdout and computes this digest;
                // the Computer never records or hashes plaintext itself.
                stdout_sha256: String::new(),
                stdout: String::from_utf8_lossy(stdout.raw()).into_owned(),
                stdout_truncated: stdout.total > (HEAD_BYTES + TAIL_BYTES) as u64,
                stdout_complete: stdout.raw_complete,
            })
        });
    let total = stdout.total.saturating_add(stderr.total);
    let mut text = String::new();
    if timed_out {
        text.push_str(&format!(
            "the command ran past its {}s time limit and was killed\n",
            seconds(timeout)
        ));
    }
    text.push_str(&format!("exit code: {}\n", exit.text()));
    if drain_lost {
        text.push_str("[the shell's output could not be drained]\n");
    }

    if total <= (HEAD_BYTES + TAIL_BYTES) as u64 {
        if stdout.total > 0 {
            text.push_str("stdout:\n");
            text.push_str(&String::from_utf8_lossy(&stdout.full()));
            text.push('\n');
        }
        if stderr.total > 0 {
            text.push_str("stderr:\n");
            text.push_str(&String::from_utf8_lossy(&stderr.full()));
            text.push('\n');
        }
        return ToolOutput {
            text,
            truncated: false,
            omitted_bytes: 0,
            shell,
        };
    }

    // One shared budget: the first HEAD_BYTES of the output and then its
    // last TAIL_BYTES. The omitted count is the real number of bytes
    // between what is shown.
    let head_stdout = HEAD_BYTES.min(stdout.total as usize);
    let head_stderr = (HEAD_BYTES - head_stdout).min(stderr.total as usize);
    let tail_stderr = TAIL_BYTES.min(stderr.total as usize);
    let tail_stdout = (TAIL_BYTES - tail_stderr).min(stdout.total as usize);
    // The omission count names what is actually missing from the answer.
    let stdout_head = stdout.prefix(head_stdout);
    let stderr_head = stderr.prefix(head_stderr);
    let stdout_tail = stdout.suffix(tail_stdout);
    let stderr_tail = stderr.suffix(tail_stderr);
    if !stdout_head.is_empty() {
        text.push_str("stdout:\n");
        text.push_str(&String::from_utf8_lossy(&stdout_head));
        text.push('\n');
    }
    if !stderr_head.is_empty() {
        text.push_str("stderr:\n");
        text.push_str(&String::from_utf8_lossy(&stderr_head));
        text.push('\n');
    }
    let shown =
        (stdout_head.len() + stderr_head.len() + stdout_tail.len() + stderr_tail.len()) as u64;
    let omitted = total.saturating_sub(shown);
    text.push_str(&format!("[... {omitted} bytes omitted ...]\n"));
    if !stdout_tail.is_empty() {
        text.push_str("stdout tail:\n");
        text.push_str(&String::from_utf8_lossy(&stdout_tail));
        text.push('\n');
    }
    if !stderr_tail.is_empty() {
        text.push_str("stderr tail:\n");
        text.push_str(&String::from_utf8_lossy(&stderr_tail));
        text.push('\n');
    }

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
        shell,
    }
}

/// Builds the action result of a shell that reported its exit.
///
/// A timeout is [`ActionStatus::TimedOut`]; an exit code of zero is
/// [`ActionStatus::Succeeded`]; anything else is a failure with the same
/// wording the in-process runtime has always used.
#[must_use]
pub fn shell_result(output: ToolOutput, outcome: &ShellOutcome) -> ActionResult {
    if outcome.timed_out {
        return ActionResult {
            status: ActionStatus::TimedOut,
            output,
            error: Some("timed out".to_owned()),
        };
    }
    if outcome.exit.code() == Some(0) {
        return ActionResult::succeeded(output);
    }
    let reason = outcome.exit.code().map_or_else(
        || "the command was terminated by a signal".to_owned(),
        |code| format!("the command exited with code {code}"),
    );

    ActionResult {
        status: ActionStatus::Failed,
        output,
        error: Some(reason),
    }
}

/// What one file read returned.
#[derive(Debug)]
pub enum FileContent {
    /// A raster image the model reads as a picture.
    Picture {
        /// The decoded picture.
        picture: Picture,
        /// The one-line summary the model reads instead of pixels.
        text: String,
    },
    /// Text rendered with its truncation details.
    Text(ToolOutput),
}

/// The raster image format a file read recognized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureFormat {
    /// Portable Network Graphics.
    Png,
    /// JPEG.
    Jpeg,
    /// WebP.
    WebP,
    /// Graphics Interchange Format.
    Gif,
}

impl PictureFormat {
    /// The format's name as a read summary spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
            Self::Gif => "GIF",
        }
    }
}

/// Recognizes the raster formats a file read may turn into a picture.
#[must_use]
pub fn picture_format(bytes: &[u8]) -> Option<PictureFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(PictureFormat::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(PictureFormat::Jpeg)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(PictureFormat::WebP)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(PictureFormat::Gif)
    } else {
        None
    }
}

/// Encodes one recognized image into the picture a Model reads.
///
/// The domain recognizes the format and owns the read bounds; the adapter
/// that links the image codec supplies the encoder, so this crate never
/// depends on a decoder.
pub type PictureEncoder = fn(&[u8], PictureFormat) -> Result<Picture, String>;

/// Renders the bytes one file read returned.
///
/// `bytes` is the whole file when it fit [`MAX_READ_BYTES`], or its beginning
/// otherwise; `tail` carries the end of a file that did not fit. `shown` names
/// the file in a summary or a refusal, and `length` is its full size. A
/// recognized image is decoded through `encode`; the read keeps the image
/// bounds even when the adapter refuses it.
///
/// # Errors
///
/// Returns the refusal for an image larger than the read limit or one the
/// adapter cannot decode.
pub fn render_file(
    bytes: &[u8],
    tail: Option<&[u8]>,
    length: u64,
    shown: &str,
    encode: PictureEncoder,
) -> Result<FileContent, String> {
    if let Some(format) = picture_format(bytes) {
        if length > MAX_READ_BYTES as u64 {
            return Err(format!(
                "the image is larger than the {MAX_READ_BYTES}-byte read limit: {shown}"
            ));
        }
        return match encode(bytes, format) {
            Ok(picture) => {
                let text = format!(
                    "image: {shown} ({}, {}x{}, {length} bytes)",
                    format.name(),
                    picture.display_width,
                    picture.display_height
                );
                Ok(FileContent::Picture { picture, text })
            }
            Err(error) => Err(format!("cannot read image {shown}: {error}")),
        };
    }
    let output = match tail {
        Some(tail) => join_head_and_tail(bytes, tail, length),
        None => truncate(String::from_utf8_lossy(bytes).into_owned()),
    };

    Ok(FileContent::Text(output))
}

fn join_head_and_tail(head: &[u8], tail: &[u8], length: u64) -> ToolOutput {
    let omitted = length
        .saturating_sub(head.len() as u64)
        .saturating_sub(tail.len() as u64);
    let mut text = String::from_utf8_lossy(head).into_owned();
    text.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
    text.push_str(&String::from_utf8_lossy(tail));

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
        shell: None,
    }
}

/// Formats a duration as seconds without inventing precision it does not have.
fn seconds(duration: Duration) -> String {
    if duration.subsec_nanos() == 0 {
        return duration.as_secs().to_string();
    }
    format!("{:.3}", duration.as_secs_f64())
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

/// Returns the common name for a Unix signal number.
#[cfg(unix)]
fn signal_name(signal: i32) -> &'static str {
    match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGCHLD => "SIGCHLD",
        libc::SIGCONT => "SIGCONT",
        libc::SIGSTOP => "SIGSTOP",
        libc::SIGTSTP => "SIGTSTP",
        libc::SIGTTIN => "SIGTTIN",
        libc::SIGTTOU => "SIGTTOU",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FileContent, HEAD_BYTES, MAX_READ_BYTES, Picture, PictureFormat, ShellStream, TAIL_BYTES,
        render_file, truncate,
    };

    /// A fake decoder that counts as a picture the read summary names.
    fn picture(bytes: &[u8], format: PictureFormat) -> Result<Picture, String> {
        let _ = (bytes, format);
        Ok(Picture {
            media_type: "image/jpeg",
            bytes: Vec::new(),
            width: 8,
            height: 8,
            display_width: 64,
            display_height: 48,
        })
    }

    #[test]
    fn a_short_output_is_whole() {
        let output = truncate("hello".to_owned());

        assert_eq!(output.text, "hello");
        assert!(!output.truncated);
    }

    #[test]
    fn a_long_output_keeps_the_head_and_tail() {
        let text = format!("{}{}", "a".repeat(HEAD_BYTES), "z".repeat(TAIL_BYTES + 100));
        let output = truncate(text);

        assert!(output.truncated);
        assert!(output.text.starts_with("aaa"));
        assert!(output.text.ends_with("zzz"));
        assert_eq!(output.omitted_bytes, 100);
    }

    #[test]
    fn the_complete_stdout_stream_is_kept_for_space_redaction() {
        let mut first = ShellStream::new();
        let mut second = ShellStream::new();
        let left = vec![b'a'; HEAD_BYTES + TAIL_BYTES + 10];
        let mut right = left.clone();
        right[HEAD_BYTES + 2] = b'b';
        first.total = left.len() as u64;
        second.total = right.len() as u64;
        first.head.extend_from_slice(&left[..HEAD_BYTES]);
        second.head.extend_from_slice(&right[..HEAD_BYTES]);
        first.raw = left;
        second.raw = right;
        assert_eq!(first.full(), second.full());
        assert_ne!(first.raw(), second.raw());
        assert!(first.raw_complete && second.raw_complete);
    }

    #[test]
    fn a_recognized_image_is_encoded_through_the_injected_encoder() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let rendered = render_file(png, None, png.len() as u64, "shot.png", picture)
            .expect("the picture is encoded");
        let FileContent::Picture { picture, text } = rendered else {
            panic!("a recognized image becomes a picture");
        };
        assert_eq!(picture.display_width, 64);
        assert_eq!(
            text,
            format!("image: shot.png (PNG, 64x48, {} bytes)", png.len())
        );
    }

    #[test]
    fn an_image_past_the_read_limit_is_refused_before_decoding() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let error = render_file(png, None, MAX_READ_BYTES as u64 + 1, "huge.png", |_, _| {
            panic!("an oversized image is never decoded")
        })
        .expect_err("an oversized image is refused");
        assert!(
            error.contains("larger than the 8388608-byte read limit"),
            "{error}"
        );
    }

    #[test]
    fn an_encoder_refusal_names_the_file_and_reason() {
        let jpeg = [0xff, 0xd8, 0xff, 0xe0];
        let error = render_file(&jpeg, None, jpeg.len() as u64, "bad.jpg", |_, _| {
            Err("the image could not be decoded: broken".to_owned())
        })
        .expect_err("the encoder refused it");
        assert_eq!(
            error,
            "cannot read image bad.jpg: the image could not be decoded: broken"
        );
    }
}
