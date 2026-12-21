//! The Computer vocabulary a Bot's loop speaks.
//!
//! A Computer is reached only through the [`ComputerRuntime`] seam: an action
//! is a value, its result is a value, and the loop never runs a shell or
//! touches a Bot's files itself. The types here are plain data and one port
//! trait, so the loop stays a pure domain crate that does not link an I/O
//! adapter. The local process runtime lives in `neha-computer`, while other
//! adapters (such as the SSH Computer) implement the seam outside the domain.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

pub use crate::record::ShellOutput;
pub use crate::vault::SecretString as SecretText;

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

/// The most bytes one `browser_navigate` URL accepts.
pub const MAX_BROWSER_URL_BYTES: usize = 8 * 1024;

/// The longest character sequence a `browser_snapshot` query accepts.
pub const MAX_BROWSER_QUERY_BYTES: usize = 256;

/// The longest key chord a browser `press` accepts.
pub const MAX_BROWSER_KEY_BYTES: usize = 64;

/// The longest text a browser `select` chooses or a value a browser control
/// receives beyond the blind secret fill bound.
pub const MAX_BROWSER_SELECT_CHARS: usize = 1024;

/// The longest file path a browser `upload` accepts, in bytes.
pub const MAX_BROWSER_PATH_BYTES: usize = 4096;

/// The most browser page tabs a snapshot lists.
pub const MAX_BROWSER_TABS: usize = 16;

/// Whether one browser control ref names the canonical `@e<digits>` shape.
///
/// The shape is checked before a ref reaches an isolated script, so a model
/// cannot smuggle JavaScript through a target field.
#[must_use]
pub fn valid_browser_ref(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("@e") else {
        return false;
    };
    !rest.is_empty() && rest.len() <= 6 && rest.bytes().all(|byte| byte.is_ascii_digit())
}

/// Returns the trimmed `http://` or `https://` URL a browser tool accepts.
///
/// Every other scheme — `file:`, `javascript:`, `data:`, `about:`, `blob:`,
/// and `chrome:` included — is refused before a URL reaches Chromium.
///
/// # Errors
///
/// Returns a readable message naming the bound or the refused URL.
pub fn validate_browser_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("browser_navigate needs an http:// or https:// URL".to_owned());
    }
    if trimmed.len() > MAX_BROWSER_URL_BYTES {
        return Err(format!(
            "a browser URL is at most {MAX_BROWSER_URL_BYTES} bytes"
        ));
    }
    if trimmed
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err("a browser URL must not contain spaces or control characters".to_owned());
    }
    let prefix: String = trimmed
        .chars()
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    let scheme = if prefix.starts_with("https://") {
        "https://"
    } else if prefix.starts_with("http://") {
        "http://"
    } else {
        let shown: String = trimmed.chars().take(64).collect();
        return Err(format!(
            "browser_navigate accepts only http:// and https:// URLs; refused {shown:?}"
        ));
    };
    let authority = &trimmed[scheme.len()..];
    let host = authority.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.starts_with(':') {
        return Err("browser_navigate needs a URL with a host".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// One action a Bot asks its Computer to run.
///
/// The channel's wire spelling is the Computer's own `WireAction`; this type's
/// own Serde shape is for tests and local transports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Runs a shell command in the workspace (POSIX `sh` on Unix, PowerShell on Windows).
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
    /// Appends content to a file in the workspace, creating it if needed.
    AppendFile {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
        /// The content to append.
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

    /// Replaces embedded NUL bytes (`'\0'`) with `U+FFFD` so tool outputs
    /// stay safe for PostgreSQL `TEXT` columns and strict model APIs.
    #[must_use]
    pub fn sanitize_nul(mut self) -> Self {
        self.text = sanitize_nul(self.text);
        if let Some(shell) = self.shell.as_mut() {
            shell.stdout = sanitize_nul(std::mem::take(&mut shell.stdout));
        }
        self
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

    /// Replaces embedded NUL bytes (`'\0'`) across output text, shell stdout,
    /// and error text.
    #[must_use]
    pub fn sanitize_nul(mut self) -> Self {
        self.output = self.output.sanitize_nul();
        self.error = self.error.map(sanitize_nul);
        self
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

    /// Returns a picture the caller inspected back to the slot the loop reads.
    ///
    /// The Space takes a screenshot's picture to compare its digest with the
    /// previous screen picture and puts a changed picture back so the loop
    /// records and sends it. A runtime with no picture slot ignores it.
    fn put_picture(&self, _picture: Picture) {}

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
        /// How far left (negative) or right (positive).
        ///
        /// Absent from a wheel decided before horizontal scrolling existed,
        /// and omitted when zero so vertical actions keep their old wire shape.
        #[serde(default, skip_serializing_if = "is_zero_i32")]
        dx: i32,
    },
}

/// Whether a horizontal scroll axis is at its default zero.
fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

/// One action a `browser_act` call runs in the Bot's Hosted browser.
///
/// Refs (`@eN`) come from the latest `browser_snapshot`; a navigation, tab
/// switch, or page change makes them stale and the action fails instead of
/// clicking or filling the wrong control.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserAction {
    /// Clicks one control from the latest snapshot.
    Click {
        /// The control's `@eN` ref.
        target: String,
    },
    /// Replaces the value of a text control and fires input and change events.
    Fill {
        /// The control's `@eN` ref.
        target: String,
        /// The text to place in the control.
        text: String,
    },
    /// Focuses an optional control and inserts text as a real text input.
    Type {
        /// The control to focus, when the call names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        /// The text to type.
        text: String,
    },
    /// Selects a `<select>` option by value.
    Select {
        /// The control's `@eN` ref.
        target: String,
        /// The option value to choose.
        value: String,
    },
    /// Presses one key or key chord, such as `Enter` or `ctrl+a`.
    Press {
        /// The key or chord.
        key: String,
    },
    /// Scrolls the page or one control by wheel steps.
    Scroll {
        /// Which way the wheel turns.
        direction: ScrollDirection,
        /// How many wheel steps, 1 through 10.
        amount: u8,
        /// The control to scroll under, or `None` for the viewport centre.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
    /// Uploads one Workspace file to a file input.
    Upload {
        /// The file input's `@eN` ref.
        target: String,
        /// The path inside the Computer's Workspace.
        path: String,
    },
    /// Blindly fills a Vault secret into a control on an HTTPS page.
    FillSecret {
        /// The control's `@eN` ref.
        target: String,
        /// The unsealed secret text; never echoed or logged.
        text: SecretText,
    },
    /// Switches to another open page tab from the snapshot's tab list.
    SwitchTab {
        /// The tab's zero-based index.
        index: u32,
    },
    /// Goes back one page in the tab's history.
    Back,
}

impl std::fmt::Debug for BrowserAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Click { target } => f.debug_struct("Click").field("target", target).finish(),
            Self::Fill { target, text } => f
                .debug_struct("Fill")
                .field("target", target)
                .field("text", text)
                .finish(),
            Self::Type { target, text } => f
                .debug_struct("Type")
                .field("target", target)
                .field("text", text)
                .finish(),
            Self::Select { target, value } => f
                .debug_struct("Select")
                .field("target", target)
                .field("value", value)
                .finish(),
            Self::Press { key } => f.debug_struct("Press").field("key", key).finish(),
            Self::Scroll {
                direction,
                amount,
                target,
            } => f
                .debug_struct("Scroll")
                .field("direction", direction)
                .field("amount", amount)
                .field("target", target)
                .finish(),
            Self::Upload { target, path } => f
                .debug_struct("Upload")
                .field("target", target)
                .field("path", path)
                .finish(),
            Self::FillSecret { target, .. } => f
                .debug_struct("FillSecret")
                .field("target", target)
                .field("text", &"[redacted]")
                .finish(),
            Self::SwitchTab { index } => f.debug_struct("SwitchTab").field("index", index).finish(),
            Self::Back => f.write_str("Back"),
        }
    }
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
    ///
    /// A query narrows the inventory to applications and windows whose app
    /// name, bundle id, pid, window id, or title contains it. An older daemon
    /// ignores the field, so the Space sends a query only to a Computer that
    /// speaks [`APP_OBSERVE_VERSION`].
    AppWindows {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
    },
    /// Reads the accessibility tree of one window from the inventory.
    AppSnapshot { window: String },
    /// Invokes one control from the Bot's latest window snapshot.
    AppClick { target: String },
    /// Types into one control from the Bot's latest snapshot.
    AppType { target: String, text: String },
    /// Types a Vault secret into one control from the Bot's latest snapshot
    /// without echoing its text or length.
    AppTypeSecret { target: String, text: SecretText },
    /// Replaces the value of a target control.
    AppSetValue { target: String, value: String },
    /// Scrolls a target control in its own window.
    AppScroll {
        target: String,
        direction: ScrollDirection,
        amount: u8,
    },
    /// Observes one application or window through its accessibility tree,
    /// optionally filtering the text and attaching a single-window picture.
    ///
    /// Every field is bounded by the loop's schema. The daemon turns the
    /// observation into qualified element refs the next [`Self::AppAct`] or
    /// [`Self::AppTypeSecret`] names, and returns the picture in the same
    /// result when `screenshot` is true.
    AppObserve {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default)]
        show_diff: bool,
        #[serde(default)]
        include_menus: bool,
        #[serde(default)]
        screenshot: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_elements: Option<u32>,
    },
    /// Runs one accessibility or input action on an observed Local
    /// application.
    ///
    /// `app` and `window` carry the context a coordinate, keyboard, or
    /// activation action needs; a target ref names its own observation.
    AppAct {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        action: AppAction,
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
        text: SecretText,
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
    /// Opens an http(s) URL in the Bot's Hosted browser.
    BrowserNavigate {
        /// The validated http(s) URL.
        url: String,
    },
    /// Reads a bounded semantic snapshot of the current Hosted browser page.
    BrowserSnapshot {
        /// Optional case-insensitive filter for controls or page text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
    },
    /// Runs one action in the Bot's Hosted browser against its latest snapshot.
    BrowserAct {
        /// The action to run.
        action: BrowserAction,
    },
}

/// One mouse button an application action names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppMouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// One keyboard modifier an application action holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppModifier {
    Command,
    Control,
    Ctrl,
    Option,
    Alt,
    Shift,
    Win,
    Fn,
}

/// How `select_text` places the selection inside the matched text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppSelectionType {
    #[default]
    Text,
    CursorBefore,
    CursorAfter,
}

/// One action an [`ScreenCommand::AppAct`] runs on a Local application.
///
/// The wire type is the normalized action: the tool's convenience spellings
/// (`double_click`, `right_click`) become a `Click` with a count or button.
/// Coordinates are model coordinates (pixels or 0..=999 when `relative`); the
/// daemon maps them through the observation that produced the latest
/// screenshot before sending native window points.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppAction {
    /// Clicks an element ref, or a window coordinate.
    Click {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<u32>,
        #[serde(default)]
        relative: bool,
        #[serde(default)]
        button: AppMouseButton,
        #[serde(default = "one_click")]
        count: u8,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<AppModifier>,
    },
    /// Moves accessibility hover or the pointer over an element or point.
    Hover {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<u32>,
        #[serde(default)]
        relative: bool,
    },
    /// Drags between two window points.
    Drag {
        from_x: u32,
        from_y: u32,
        to_x: u32,
        to_y: u32,
        #[serde(default)]
        relative: bool,
        #[serde(default)]
        button: AppMouseButton,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<AppModifier>,
    },
    /// Scrolls a component in either axis.
    ///
    /// The target is an observed element ref (the legacy `agent-desktop`
    /// driver scrolls the element itself), or a window point `x`/`y` in the
    /// latest screenshot's pixels (or relative thousandths). The two forms
    /// are mutually exclusive; `target` is optional so an older Space and
    /// daemon keep exchanging the coordinate form unchanged.
    Scroll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<u32>,
        #[serde(default)]
        relative: bool,
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
    },
    /// Types text into the focused control, or the target's application.
    Type {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        text: String,
    },
    /// Replaces one element's value.
    SetValue { target: String, value: String },
    /// Selects matched text inside one element.
    SelectText {
        target: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix: Option<String>,
        #[serde(default)]
        selection_type: AppSelectionType,
    },
    /// Presses one key with optional modifiers.
    Key {
        key: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<AppModifier>,
    },
    /// Pastes text using the platform's bounded paste route.
    Paste {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        text: String,
    },
    /// Invokes an element's default accessibility action.
    Invoke { target: String },
    /// Performs one named accessibility action, with an optional JSON
    /// argument serialized as text.
    PerformAction {
        target: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        argument: Option<String>,
    },
    /// Restores a window in the background.
    Show,
    /// Brings an application to the foreground.
    Activate,
    /// Waits before the next action.
    Wait { ms: u64 },
}

const fn one_click() -> u8 {
    1
}

impl std::fmt::Debug for ScreenCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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
            Self::AppWindows { query } => {
                f.debug_struct("AppWindows").field("query", query).finish()
            }
            Self::AppObserve {
                app,
                window,
                query,
                show_diff,
                include_menus,
                screenshot,
                max_elements,
            } => f
                .debug_struct("AppObserve")
                .field("app", app)
                .field("window", window)
                .field("query", query)
                .field("show_diff", show_diff)
                .field("include_menus", include_menus)
                .field("screenshot", screenshot)
                .field("max_elements", max_elements)
                .finish(),
            Self::AppAct {
                app,
                window,
                action,
            } => f
                .debug_struct("AppAct")
                .field("app", app)
                .field("window", window)
                .field("action", action)
                .finish(),
            Self::BrowserNavigate { url } => {
                f.debug_struct("BrowserNavigate").field("url", url).finish()
            }
            Self::BrowserSnapshot { query } => f
                .debug_struct("BrowserSnapshot")
                .field("query", query)
                .finish(),
            Self::BrowserAct { action } => f
                .debug_struct("BrowserAct")
                .field("action", action)
                .finish(),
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
            Self::AppWindows { .. }
                | Self::AppSnapshot { .. }
                | Self::AppClick { .. }
                | Self::AppType { .. }
                | Self::AppTypeSecret { .. }
                | Self::AppSetValue { .. }
                | Self::AppScroll { .. }
                | Self::AppObserve { .. }
                | Self::AppAct { .. }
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
        match self {
            Self::AppAct { action, .. } => !matches!(action, AppAction::Wait { .. }),
            Self::Pointer { .. }
            | Self::Type { .. }
            | Self::TypeSecret { .. }
            | Self::Key { .. }
            | Self::AppClick { .. }
            | Self::AppType { .. }
            | Self::AppTypeSecret { .. }
            | Self::AppSetValue { .. }
            | Self::AppScroll { .. }
            | Self::BrowserNavigate { .. }
            | Self::BrowserAct { .. } => true,
            _ => false,
        }
    }

    /// Whether this operation belongs to a Hosted browser's CDP tools.
    #[must_use]
    pub fn is_browser(&self) -> bool {
        matches!(
            self,
            Self::BrowserNavigate { .. } | Self::BrowserSnapshot { .. } | Self::BrowserAct { .. }
        )
    }

    /// Whether this operation scrolls along the horizontal wheel axis.
    #[must_use]
    pub fn has_horizontal_scroll(&self) -> bool {
        matches!(self, Self::Pointer { pointer: Pointer::Scroll { dx, .. } } if *dx != 0)
    }
}

/// Which native application-control driver a Local Computer offers.
///
/// A greeting reports it so the Space and the User know whether the machine
/// runs the verified resident DSH helper, the older `agent-desktop` CLI, or
/// no application driver at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppControlDriver {
    /// No application driver is available on this machine.
    #[default]
    None,
    /// The verified resident DSH Computer Use helper.
    DshCua,
    /// The v1.4.0 external `agent-desktop` CLI.
    AgentDesktop,
}

impl AppControlDriver {
    /// Whether this Computer offers no application driver.
    #[must_use]
    pub fn is_none(self) -> bool {
        matches!(self, Self::None)
    }

    /// The stable wire and log spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::DshCua => "dsh-cua",
            Self::AgentDesktop => "agent-desktop",
        }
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
}

impl AccessFrame {
    /// Whether this frame grants nothing beyond a Bot's own Workspace.
    ///
    /// A frame that carries no grants is omitted from a serialized request.
    #[must_use]
    pub fn is_default(&self) -> bool {
        !self.full_access
            && self.write_roots.is_empty()
            && self.read_roots.is_empty()
            && self.current_grants.is_none()
            && self.current_read_grants.is_none()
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

/// How long a Computer keeps an exited background session's in-memory output
/// buffer so its wake can be read.
///
/// The record is reclaimed after this even if its output was never read: the
/// wake names the session, and the Space keeps its own copy of the tail.
pub const EXITED_BACKGROUND_RETENTION: Duration = Duration::from_secs(30 * 60);
/// How long the Space retains an exited background session's lightweight
/// metadata (working directory, label, command summary for one-click resume)
/// in SQL after it exits.
pub const EXITED_BACKGROUND_METADATA_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The default longest a one-shot watch may stay armed, in seconds.
pub const DEFAULT_WATCH_MAX_SECS: u32 = 600;
/// The most output one process read returns across both streams.
pub const MAX_PROCESS_READ_BYTES: usize = 16 * 1024;

/// Why a one-shot silence watch fired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchReason {
    /// The session stayed silent for the watch's idle window after activity.
    Idle,
    /// The watch reached its maximum wait before the session settled.
    Timeout,
}

/// One background session as a Computer lists it after a reconnect.
///
/// The Space keys its sessions by the Computer's own id and keeps a withheld
/// output tail per stream. Without the cursors it stopped reading at, a Space
/// restart could not continue the same session without a cursor mismatch, so
/// the synchronization frame carries them instead of the output itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedProcessSession {
    /// The Bot whose folder and access the session uses.
    pub bot: String,
    /// The deterministic ownership key the session belongs to.
    pub owner_key: String,
    /// The session id.
    pub session: String,
    /// Whether the session runs on a terminal.
    pub pty: bool,
    /// Whether the process is still running.
    pub running: bool,
    /// The exit code, when the process exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Whether a `ProcessEnded` for this session is still waiting in the
    /// Computer's offline queue and follows this list.
    ///
    /// The Space must not synthesize an empty wake from `running == false` for
    /// such a session: the replayed exit event carries the real snapshot and
    /// stop reason, and answering first would spend the wake on nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_pending_exit_event: bool,
    /// The first stdout byte the Space has not read.
    pub stdout_cursor: u64,
    /// The first stderr byte the Space has not read.
    pub stderr_cursor: u64,
}

/// One session whose process ended, as a channel reports it to the Space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEnded {
    /// The Bot whose session ended.
    pub bot: String,
    /// The Run that started the session.
    pub run: String,
    /// The session that ended.
    pub session: String,
    /// The owner of a background session; absent for a Run-bound one.
    pub owner_key: Option<String>,
    /// The exit code, when the process exited normally.
    pub exit_code: Option<i32>,
    /// The name of the signal that ended the process, if one did.
    pub signal: Option<String>,
    /// Why the Computer ended the session, when it was not the process
    /// itself.
    pub stop_reason: Option<String>,
    /// The session's last output, for the Space to scrub.
    pub snapshot: Option<String>,
}

/// One armed watch that fired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchFired {
    /// The Bot whose session the watch belongs to.
    pub bot: String,
    /// The owner of the background session.
    pub owner_key: String,
    /// The session that went quiet.
    pub session: String,
    /// The watch's generation, so a late duplicate is ignored.
    pub watch_id: u64,
    /// Whether the session went quiet or the watch ran out of time.
    pub reason: WatchReason,
    /// The session's current output, for the Space to scrub.
    pub snapshot: String,
}

/// One event a Computer publishes about a session.
///
/// The events outlive one channel: while no Space reads them they wait in a
/// small offline queue and are flushed after the next reconnect's
/// [`SyncedProcessSession`] list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// A session's process ended.
    Ended(SessionEnded),
    /// A one-shot silence watch fired.
    WatchFired(WatchFired),
}

impl SessionEvent {
    /// Whether this is a watch event, which offline retention may drop first.
    #[must_use]
    pub fn is_watch(&self) -> bool {
        matches!(self, Self::WatchFired(_))
    }

    /// Whether this event belongs to a background session.
    ///
    /// Only a background session outlives the channel that started it, so only
    /// its events are worth keeping for the next channel. A Run-bound session
    /// ends with its Run and the channel: a Space that reconnects has already
    /// given up on it, and its notice would crowd out a real wake.
    #[must_use]
    pub fn is_background(&self) -> bool {
        match self {
            Self::Ended(ended) => ended.owner_key.is_some(),
            Self::WatchFired(_) => true,
        }
    }
}

/// One session as a listing describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    /// The session id.
    pub session: String,
    /// The command line the session runs.
    pub command: String,
    /// A short human-readable label a background session carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether this session outlives its Run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// The owner key of a background session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_key: Option<String>,
    /// Whether the session runs on a terminal.
    pub pty: bool,
    /// Whether a one-shot watch is armed on this session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch_armed: bool,
    /// Whether the Space is woken when this background session exits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify_on_exit: bool,
    /// Whether the process has ended.
    pub exited: bool,
    /// The first stdout byte an unread session would return.
    pub stdout_cursor: u64,
    /// The first stderr byte an unread session would return.
    pub stderr_cursor: u64,
}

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
/// Version 12 adds `HostFrame::Cancel` so the Space can end a queued or
/// running action or file transfer when a caller stops waiting instead of
/// blocking later requests. Version 13 adds `HostFrame::Action::secret_files`
/// so a multi-line credential travels to the action's sandbox as a private
/// file: the Computer writes each pair to a `0600` file and sets its variable
/// to that path. A Space accepts version 13 and version 12 during a rolling
/// upgrade, sends no `Cancel` frame to a version 11 Computer, and sends no
/// secret file to one either. Version 14 adds the managed process and PTY
/// session frames: the Space starts one, reads its output by cursor, writes its
/// input, stops it, lists the sessions of a Run, and ends a whole Run's
/// sessions. A Space accepts version 14 and version 13 during a rolling
/// upgrade and never sends a process frame to a version 13 Computer.
/// Version 16 adds `ScreenCommand::TypeSecret` and
/// `ScreenCommand::AppTypeSecret` so a Space can blindly type a sealed Vault
/// value into a Hosted screen or Local application control without returning
/// its text or length.
/// Version 17 adds optional `cwd` on `HostFrame::ProcessStart` and
/// `wait_for_exit` (plus waits up to five minutes) on `HostFrame::ProcessRead`,
/// and retires `AccessFrame::cli_bridges`. A Space accepts version 17 and
/// version 16 during a rolling upgrade and refuses `cwd` or `wait_for_exit` on
/// a version 16 Computer instead of silently dropping them. Version 18 adds
/// persistent background sessions, the rendered terminal screen, the one-shot
/// silence watch, and the reconnect synchronization frames. A Space accepts
/// version 18 and version 17 during a rolling upgrade; it refuses a background
/// start, a screen read, or a watch on a version 17 Computer instead of
/// silently dropping the request, and drops a `HostFrame::ProcessStopScope` it
/// cannot send instead of closing the channel. Version 18 also carries
/// `HostFrame::ProcessPeek`, the cursor-free read a person watching a terminal
/// uses; a Space sends it only to a version 18 Computer and refuses the client
/// inspect command on a version 17 one.
/// Version 19 makes a Local Computer's native execution explicit: a Local
/// daemon reports `sandbox: false` and `read_isolation: None`, accepts a run
/// directory, and ignores the access fields for its file decisions, while a
/// Hosted worker keeps reporting its container as the sandbox. The access
/// fields stay on the wire so the pre-19 fence path remains decodable.
///
/// Version 20 adds unified control input: `ControlEvent::Text` for a text
/// submission, an optional horizontal axis on `ControlEvent::Wheel`, the
/// text and horizontal-wheel capability bits and platform name on
/// `DeviceFrame::Hello`, and `DeviceFrame::ControlRejected` for one event the
/// screen cannot take without ending its session. A Space sends no text event
/// or horizontal wheel to a Computer that does not declare the new
/// capabilities.
///
/// Version 21 adds the Run's working directory to `HostFrame::Write` so a
/// relative File delivery resolves inside that folder instead of the Bot's own
/// folder, and carries the configured-folder fallback marker with it. It also
/// adds the Hosted Computer screen size: the one-way
/// `HostFrame::ScreenGeometry` restatement and the acknowledged
/// `HostFrame::SetScreenGeometry` request, answered by
/// `DeviceFrame::ScreenGeometryApplied`. A Space accepted versions 18 through
/// 21 while version 21 was current. It sends no geometry frame to a version 20
/// Computer, refuses a resolution change while a version 20 Computer is
/// connected or offline, and refuses a version 20 Worker whose Computer has a
/// non-standard recorded size. It sends neither Write field to a version 20 or
/// older Computer: a relative write that needs the working folder is refused
/// with an upgrade message before serialization instead of landing in the
/// Bot's folder.
///
/// Version 22 adds the resident Local application-control surface: the
/// `app_observe` and `app_act` screen commands, `AppWindows`'s optional query,
/// and the greeting's [`AppControlDriver`]. A Space refuses the new commands
/// and queries on an older Computer and falls back to the legacy inventory.
///
/// Version 23 adds Computer-local MCP: `HostFrame::McpList` and
/// `HostFrame::McpCall` list and call the MCP servers the machine's owner
/// configured in `<computer_home>/mcp.json`, answered by
/// `DeviceFrame::McpTools` and `DeviceFrame::McpResult`, and
/// `DeviceFrame::Hello` reports the configured server names with a bounded
/// status. A Space sends no MCP frame to a version 22 or older Computer: that
/// daemon would close the channel on the unknown frame, so the request is
/// refused with an upgrade message instead. Version 23 is also
/// [`COMPUTER_MCP_VERSION`].
///
/// Version 24 adds the Hosted browser semantic tools (`browser_navigate`,
/// `browser_snapshot`, `browser_act`) over the visible Worker browser's
/// loopback CDP port, and the horizontal axis on a screen pointer scroll. A
/// Space sends no browser command or horizontal scroll to a version 23 or
/// older Computer: an older daemon would reject the unknown command and drop
/// the channel, and an older pointer scroll would ignore the horizontal axis.
/// Version 25 adds the Computer's working directory to the channel: a Bot's
/// locked single-component folder (`bot_folder`) on `HostFrame::Action`,
/// `HostFrame::Read`, `HostFrame::Write`, and `HostFrame::ProcessStart`, the
/// acknowledged `HostFrame::SetWorkspace` request answered by
/// `DeviceFrame::WorkspaceUpdated`, and the multi-Bot `shared/` request
/// (`ensure_shared`) on `HostFrame::Action` and `HostFrame::ProcessStart`. A
/// Space sends no `bot_folder` or `ensure_shared` field to a version 24 or
/// older Computer, which would fall back to `<bot-id>` and never see a v25
/// frame field it does not know; it refuses a workspace change while a
/// version 24 or older Computer is paired or offline. A v24 daemon already
/// ignores the optional fields, so the frames stay forward-compatible, but
/// the Space still omits them for a peer that cannot honor them.
///
/// Version 26 adds `WireAction::AppendFile` so `write_file(..., append: true)`
/// appends atomically without overwriting existing bytes. A Space refuses
/// `AppendFile` on a version 25 or older Computer instead of sending an
/// unknown variant that would close the channel.
///
/// Version 27 adds the owner-editable Computer MCP configuration:
/// `HostFrame::McpConfigGet` and `HostFrame::McpConfigSet` read and replace the
/// owner's local server table, answered by `DeviceFrame::McpConfig`, and
/// `DeviceFrame::McpInventoryUpdated` pushes the refreshed inventory (names,
/// state, and tool counts only) after the daemon hot-reloads it. The same
/// version pre-reserves `HostFrame::RemoveEmptyBotDir`, a one-way notice that
/// removes one empty Bot folder under the Computer's Workspace without
/// recursion. A Space sends none of these frames to a version 26 or older
/// Computer: that daemon closes its whole channel on an unknown frame, so the
/// request is refused with an upgrade message instead. A Space accepts
/// versions 18 through 27 during a rolling upgrade.
pub const CHANNEL_VERSION: u32 = 27;

/// The channel version that first carries `WireAction::AppendFile`.
///
/// A Space sends none to a Computer that speaks an older version: that daemon
/// would close its channel on the unknown action variant.
pub const APPEND_FILE_VERSION: u32 = 26;

/// The oldest Computer channel version this Space still accepts.
///
/// A version 17 daemon is refused before it can claim the Computer, so it never
/// receives an action it cannot serve.
pub const MIN_CHANNEL_VERSION: u32 = 18;

/// The channel version that first carries the Run's working directory on
/// `HostFrame::Write`.
///
/// A File delivery is a write rather than an action: an older daemon ignores
/// the new fields and resolves a relative path in the Bot's folder, which is a
/// different file when the Run works in a configured folder. A Space refuses
/// that relative write on an older daemon, and omits the fields when the path
/// is absolute or no working directory applies.
pub const WRITE_WORKING_DIR_VERSION: u32 = 21;

/// The channel version that first carries `HostFrame::Cancel`.
///
/// Cancel was introduced in channel version 12, so a version 12 Computer must
/// still receive it: a Space's frame gate uses this number, not
/// [`CHANNEL_VERSION`], so the next bump does not start dropping a
/// cancellation the peer already understands.
pub const CANCEL_VERSION: u32 = 12;

/// The channel version that first carries `HostFrame::Action::secret_files`.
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

/// The channel version that first carries `ScreenCommand::TypeSecret` and
/// `ScreenCommand::AppTypeSecret`.
///
/// A Space sends neither to a Computer that speaks an older version: that
/// daemon would reject the unknown screen command variant.
pub const SECRET_SCREEN_VERSION: u32 = 16;

/// The channel version that first carries `HostFrame::ProcessStart::cwd` and
/// `HostFrame::ProcessRead::wait_for_exit` (and long reads up to five minutes).
///
/// A Space refuses those options on an older Computer so a session never runs
/// silently in the wrong directory or ignores `wait_for_exit`.
pub const PROCESS_CWD_WAIT_VERSION: u32 = 17;

/// The channel version that first carries persistent background sessions.
///
/// A background start, a rendered screen read, a one-shot watch, a reconnect
/// synchronization frame, and the ownership fields on the process frames all
/// arrive with this version. A Space refuses those options on an older
/// Computer instead of silently dropping the request, and never sends a
/// `HostFrame::ProcessStopScope` to one: an older daemon would reject the
/// unknown frame and drop the whole channel.
pub const PROCESS_BACKGROUND_VERSION: u32 = 18;

/// The channel version that first carries `HostFrame::ProcessPeek`.
///
/// A person inspecting a terminal must not move the Bot's shared read cursor,
/// so the peek has its own frame. It arrived with the background channel, so
/// the same version 17 Computer that refuses a background read also refuses
/// this one.
pub const PROCESS_PEEK_VERSION: u32 = 18;

/// The channel version that first carries unified control input.
///
/// Text submissions, the horizontal wheel axis, the matching greeting
/// capability bits, and `DeviceFrame::ControlRejected` arrive together in
/// version 20. A Space sends none of them to a Computer that speaks an older
/// version: an old daemon would refuse the unknown event or field and drop the
/// channel. This stays its own number so the next bump does not start dropping
/// input a Computer already understands.
pub const CONTROL_INPUT_VERSION: u32 = 20;

/// The channel version that first carries the Hosted screen size frames.
///
/// A Space sends no geometry frame to a Computer that speaks an older version:
/// an old daemon would refuse the unknown frame and drop the whole channel.
/// This stays its own number so the next bump does not start dropping
/// resolution changes a Computer already understands.
pub const SCREEN_GEOMETRY_VERSION: u32 = 21;

/// The channel version that first carries `ScreenCommand::AppObserve`,
/// `ScreenCommand::AppAct`, and `ScreenCommand::AppWindows`'s query.
///
/// A Space never sends those commands to a Computer that speaks an older
/// version: that daemon would reject the unknown variant or ignore the query
/// and answer with a different observation. The new tools are refused before
/// approval and again after the channel binds.
pub const APP_OBSERVE_VERSION: u32 = 22;

/// The channel version that added Local permission guidance frames.
///
/// Older daemons close the channel on an unknown `HostFrame`, so the Space
/// refuses the request before sending it to a daemon below this version.
pub const PERMISSION_REQUEST_VERSION: u32 = 22;

/// The channel version that first carries Computer-local MCP frames.
///
/// A Computer's owner configures MCP servers on that machine and the Space
/// lists their tools and calls them over the outbound channel. A Space sends
/// no `HostFrame::Mcp*` frame to a Computer that speaks an older version: that
/// daemon would reject the unknown frame and close the channel, so requests
/// fail with an upgrade message instead. A Computer MCP server never receives
/// a Space Vault credential; the frames therefore carry no credential, env, or
/// secret field at all.
pub const COMPUTER_MCP_VERSION: u32 = 23;
/// The channel version that first carries the owner-editable Computer MCP
/// configuration.
///
/// `HostFrame::McpConfigGet` and `HostFrame::McpConfigSet` arrive in version
/// 27, answered by `DeviceFrame::McpConfig`, and a successful save pushes
/// `DeviceFrame::McpInventoryUpdated`. An older daemon would reject the
/// unknown frames and close the channel, so the Space refuses the request with
/// an upgrade message instead.
pub const COMPUTER_MCP_CONFIG_VERSION: u32 = 27;
/// The channel version that first carries `HostFrame::RemoveEmptyBotDir`.
///
/// The notice asks a Computer to remove one empty Bot folder with a
/// non-recursive `remove_dir` after the daemon's path fence accepts the folder
/// name. An older daemon closes the channel on an unknown frame, so a Space
/// sends it only to a Computer that speaks this version or newer.
pub const REMOVE_EMPTY_BOT_DIR_VERSION: u32 = 27;
/// The most Computer MCP servers one machine may configure.
pub const COMPUTER_MCP_MAX_SERVERS: usize = 32;
/// The longest configured Computer MCP server name a machine can store.
pub const COMPUTER_MCP_MAX_NAME_CHARS: usize = 64;
/// The most arguments one Computer MCP server entry may name.
pub const COMPUTER_MCP_MAX_ARGS: usize = 64;
/// The most environment entries one Computer MCP server entry may carry.
pub const COMPUTER_MCP_MAX_ENV: usize = 64;
/// The longest command line one Computer MCP server entry may name, in bytes.
pub const COMPUTER_MCP_MAX_COMMAND_BYTES: usize = 4096;
/// The most argument bytes one Computer MCP server entry may carry.
pub const COMPUTER_MCP_MAX_ARGS_BYTES: usize = 64 * 1024;
/// The most environment bytes one Computer MCP server entry may carry.
pub const COMPUTER_MCP_MAX_ENV_BYTES: usize = 64 * 1024;
/// The longest startup window a Computer-local MCP server configuration may
/// ask for, in seconds.
///
/// The daemon enforces each server's own `startup_timeout_secs`; the Space
/// waits just past this maximum for a full on-demand cold start.
pub const COMPUTER_MCP_MAX_STARTUP_TIMEOUT_SECS: u64 = 300;
/// The full budget for one on-demand Computer MCP cold start.
///
/// The daemon enforces each server's configured `startup_timeout_secs` (at
/// most [`COMPUTER_MCP_MAX_STARTUP_TIMEOUT_SECS`]); the Space waits just past
/// that maximum for the answer.
pub const COMPUTER_MCP_STARTUP_BUDGET: Duration =
    Duration::from_secs(COMPUTER_MCP_MAX_STARTUP_TIMEOUT_SECS + 10);
/// How long automatic discovery waits for a cold Computer MCP server.
///
/// Ordinary chat must not wait for a slow or hung local server: a server that
/// misses this short budget stays a pending group the Model can load on
/// demand, and warms in the background for later Runs.
pub const COMPUTER_MCP_DISCOVERY_BUDGET: Duration = Duration::from_secs(3);
/// The channel version that first carries a Local Computer's native execution.
///
/// A version 19 Local daemon reports `sandbox: false` and `read_isolation:
/// None`, accepts a run directory, and stops fencing its file tools, while a
/// Hosted worker keeps reporting its container as the sandbox. This is kept
/// separate from [`CHANNEL_VERSION`]: the Space still asks a version 19 Local
/// daemon for full access on execution frames and keeps the old fence on its
/// file frames.
pub const LOCAL_NATIVE_VERSION: u32 = 19;

/// The channel version that first carries the Hosted browser semantic tools.
///
/// A daemon that predates `ScreenCommand::BrowserNavigate`,
/// `BrowserSnapshot`, and `BrowserAct` would reject the unknown variant and
/// drop the whole channel, so a Space refuses those commands before sending
/// them to an older Computer. This stays its own number so a later bump does
/// not start sending browser commands to a Computer that cannot serve them.
pub const BROWSER_CDP_VERSION: u32 = 24;

/// The channel version that first carries the horizontal screen scroll axis.
///
/// An older daemon ignores the `dx` field on `Pointer::Scroll`, so a Space
/// refuses a horizontal scroll to it instead of silently turning nothing.
pub const HORIZONTAL_SCROLL_VERSION: u32 = 24;

/// The channel version that first carries a Computer's working-directory
/// management.
///
/// A Space sends `HostFrame::SetWorkspace` only to a Computer that speaks this
/// version or newer: an older daemon would reject the unknown frame and drop
/// the channel, so the change is refused with an upgrade message instead. The
/// same version carries the `bot_folder` field on the action, read, write, and
/// process-start frames and the multi-Bot `shared/` request.
pub const WORKSPACE_MANAGEMENT_VERSION: u32 = 25;

/// Returns why a Computer of one channel version cannot run a process session.
///
/// A daemon that predates the process frames would drop the whole channel on
/// one it does not know, so the Space refuses the call before sending it.
#[must_use]
pub fn process_version_refusal(version: u32) -> Option<String> {
    if version >= PROCESS_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot run managed process sessions; update the Computer to channel version {PROCESS_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot serve `process_start`
/// with an explicit `cwd`.
#[must_use]
pub fn process_cwd_version_refusal(version: u32) -> Option<String> {
    if version >= PROCESS_CWD_WAIT_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which does not support process_start with cwd; update the Computer to channel version {PROCESS_CWD_WAIT_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot serve `process_read`
/// with `wait_for_exit`.
#[must_use]
pub fn process_wait_for_exit_version_refusal(version: u32) -> Option<String> {
    if version >= PROCESS_CWD_WAIT_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which does not support process_read with wait_for_exit; update the Computer to channel version {PROCESS_CWD_WAIT_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot serve one managed
/// process call.
///
/// A daemon older than [`PROCESS_VERSION`] would drop the whole channel on any
/// process frame, and a daemon older than [`PROCESS_CWD_WAIT_VERSION`] would
/// silently ignore `cwd` or `wait_for_exit`.
#[must_use]
pub fn process_call_version_refusal(
    version: u32,
    call: &ProcessCall,
    owner_key: Option<&str>,
) -> Option<String> {
    if let Some(reason) = process_version_refusal(version) {
        return Some(reason);
    }
    // A background session, a rendered screen, and a silence watch arrived
    // with `PROCESS_BACKGROUND_VERSION`. An older daemon ignores the fields
    // and would run a very different request than the Model asked for.
    let background = owner_key.is_some()
        || match call {
            ProcessCall::Start {
                background,
                label,
                notify_on_exit,
                watch_idle_secs,
                ..
            } => *background || label.is_some() || *notify_on_exit || watch_idle_secs.is_some(),
            ProcessCall::Read {
                view,
                watch_idle_secs,
                ..
            } => !view.is_stream() || watch_idle_secs.is_some(),
            ProcessCall::Write {
                watch_idle_secs, ..
            } => watch_idle_secs.is_some(),
            ProcessCall::Stop { .. } | ProcessCall::List => false,
        };
    if background {
        return process_background_version_refusal(version);
    }
    match call {
        ProcessCall::Start { cwd: Some(_), .. } => process_cwd_version_refusal(version),
        ProcessCall::Read {
            wait_for_exit: true,
            ..
        } => process_wait_for_exit_version_refusal(version),
        _ => None,
    }
}

/// Returns why a Computer of one channel version cannot serve a persistent
/// background feature.
#[must_use]
pub fn process_background_version_refusal(version: u32) -> Option<String> {
    if version >= PROCESS_BACKGROUND_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which does not support persistent background process sessions, terminal screen reads, or silence watches; update the Computer to channel version {PROCESS_BACKGROUND_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot serve a cursor-free
/// terminal inspect.
///
/// A version 17 daemon would reject the unknown frame and close the whole
/// channel, so the refusal happens before serialization.
#[must_use]
pub fn process_peek_version_refusal(version: u32) -> Option<String> {
    if version >= PROCESS_PEEK_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot inspect a background terminal without moving the Bot's read cursor; update the Computer to channel version {PROCESS_PEEK_VERSION} and reconnect it, then try again"
    ))
}

/// Why Local application control is refused when the acting User is not the
/// Computer's owner or no ready app driver is attached.
pub const LOCAL_APP_CONTROL_REFUSAL: &str =
    "Local app control requires the Computer owner and a ready driver";

/// Returns why an offline Local Computer cannot run an action right now.
#[must_use]
pub fn local_offline_refusal(name: &str) -> String {
    format!("{name} is offline, so nothing can run there now")
}

/// Returns why a Computer of one channel version cannot blindly type a Vault
/// secret into a Screen or desktop app.
///
/// A daemon that predates `ScreenCommand::TypeSecret` and
/// `ScreenCommand::AppTypeSecret` would reject the unknown variant, so the
/// Space refuses before Approval and again after binding the channel.
#[must_use]
pub fn secret_screen_version_refusal(version: u32) -> Option<String> {
    if version >= SECRET_SCREEN_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot blindly type Vault secrets; update the Computer to channel version {SECRET_SCREEN_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot serve the resident
/// Local application-control tools (`app_observe`, `app_act`, or a filtered
/// `app_windows`).
///
/// A daemon older than [`APP_OBSERVE_VERSION`] would reject the unknown
/// `ScreenCommand` variant or ignore `AppWindows`'s query, so the Space
/// refuses before approval and again after binding the channel.
#[must_use]
pub fn app_observe_version_refusal(version: u32) -> Option<String> {
    if version >= APP_OBSERVE_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which does not support the full Local application-control surface (app_observe, app_act, or a filtered app_windows); update the Computer to channel version {APP_OBSERVE_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot run Hosted browser
/// semantic tools.
///
/// A daemon older than [`BROWSER_CDP_VERSION`] would reject the unknown
/// `ScreenCommand::Browser*` variant and drop the whole channel, so the Space
/// refuses before serialization and again after binding.
#[must_use]
pub fn browser_cdp_version_refusal(version: u32) -> Option<String> {
    if version >= BROWSER_CDP_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot run Hosted browser tools; update the Computer to channel version {BROWSER_CDP_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot scroll horizontally.
///
/// A daemon older than [`HORIZONTAL_SCROLL_VERSION`] ignores the horizontal
/// axis on `Pointer::Scroll`, so the Space refuses the action instead of
/// silently scrolling the wrong way.
#[must_use]
pub fn horizontal_scroll_version_refusal(version: u32) -> Option<String> {
    if version >= HORIZONTAL_SCROLL_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot scroll horizontally; update the Computer to channel version {HORIZONTAL_SCROLL_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot append to a file.
///
/// A daemon older than [`APPEND_FILE_VERSION`] cannot decode
/// `WireAction::AppendFile` and would close its channel on receipt, so the
/// Space refuses the action cleanly instead of serializing it.
#[must_use]
pub fn append_file_version_refusal(version: u32) -> Option<String> {
    if version >= APPEND_FILE_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot append to files; update the Computer to channel version {APPEND_FILE_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot resolve a relative
/// File delivery inside the Run's working directory.
#[must_use]
pub fn write_working_dir_version_refusal(version: u32) -> Option<String> {
    if version >= WRITE_WORKING_DIR_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot write a relative File path inside the Run's working folder; update the Local Computer daemon to channel version {WRITE_WORKING_DIR_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot serve Computer MCP.
///
/// A daemon that predates the Computer MCP frames would reject the unknown
/// frame and close its whole channel, so the Space fails the request with an
/// upgrade message instead of sending it.
#[must_use]
pub fn computer_mcp_version_refusal(version: u32) -> Option<String> {
    if version >= COMPUTER_MCP_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot serve Computer MCP tools; update the Computer to channel version {COMPUTER_MCP_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot read or change its
/// Computer MCP configuration.
///
/// A daemon that predates the configuration frames would reject the unknown
/// frame and close its whole channel, so the Space fails the request with an
/// upgrade message instead of sending it.
#[must_use]
pub fn computer_mcp_config_version_refusal(version: u32) -> Option<String> {
    if version >= COMPUTER_MCP_CONFIG_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot read or change its Computer MCP servers; update the Computer to channel version {COMPUTER_MCP_CONFIG_VERSION} and reconnect it, then try again"
    ))
}

/// Returns why a Computer of one channel version cannot remove an empty Bot
/// folder.
///
/// A daemon that predates the notice would close its whole channel on an
/// unknown frame, so the Space sends none to it.
#[must_use]
pub fn remove_empty_bot_dir_version_refusal(version: u32) -> Option<String> {
    if version >= REMOVE_EMPTY_BOT_DIR_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot remove empty Bot folders; update the Computer to channel version {REMOVE_EMPTY_BOT_DIR_VERSION} and reconnect it, then try again"
    ))
}

/// The timestamp prefix of the identifier the Space mints for one Computer MCP
/// server.
///
/// A Computer MCP server has no Space record, so its synthetic identifier
/// keeps the fixed timestamp `1`: no [`Id::new`](crate::id::Id::new) can ever
/// carry it, which lets a record reader tell a Computer MCP server from a
/// Space MCP server without changing the record schema. The remaining bits
/// hash the Computer and the server's configured name, so every Run of one
/// machine resolves the same server to the same identifier.
const COMPUTER_MCP_ID_EPOCH_MS: u64 = 1;

/// Returns the stable synthetic identifier for one Computer MCP server.
///
/// The catalog records a Computer MCP tool's calls under this identifier and
/// the tool's original name, so a replay pins the Computer and server the
/// answer was made for. The wire's user-facing name stays `computer:<server>`.
#[must_use]
pub fn computer_mcp_server_id(computer: crate::id::Id, server: &str) -> crate::id::Id {
    crate::id::Id::from_deterministic(
        COMPUTER_MCP_ID_EPOCH_MS,
        &[
            b"computer-mcp",
            computer.as_uuid().as_bytes(),
            server.as_bytes(),
        ],
    )
}

/// Whether an identifier names a synthetic Computer MCP server.
///
/// [`computer_mcp_server_id`] keeps the fixed epoch timestamp, which an
/// ordinary identifier minted from the current clock never has.
#[must_use]
pub fn is_computer_mcp_server(id: crate::id::Id) -> bool {
    id.timestamp_ms() == COMPUTER_MCP_ID_EPOCH_MS
}

/// What a Computer reports about one configured MCP server.
///
/// A greeting carries only names, state, and the tool count when a server has
/// run; it never carries the server's command, arguments, working directory,
/// or environment, which stay on the owner's machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct McpServerInfo {
    /// The server's configured name.
    pub name: String,
    /// Whether its process is idle, running, or failed.
    #[serde(default)]
    pub state: McpServerState,
    /// How many tools it last listed, when it has listed any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_count: Option<u32>,
}

/// Whether a configured Computer MCP server's process is up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpServerState {
    /// Configured on the machine, not started yet.
    #[default]
    Idle,
    /// Running and ready to serve calls.
    Running,
    /// Its last start or call failed; the next request retries it.
    Failed,
}

/// One Computer-local MCP server's complete configuration.
///
/// The owner's machine is the only authority for this configuration: it lives
/// in `<computer_home>/mcp.json` plus the `mcp-timeouts.json` sidecar, and the
/// Space never records it. The owner reads it over the owner-only channel with
/// `HostFrame::McpConfigGet` and replaces the whole table with
/// `HostFrame::McpConfigSet`, so every field here — including `cwd` and the
/// timeout overrides an editing form does not show — survives a round trip.
/// A Set that omits a field clears it and a Set that omits a server removes
/// it; the client edits the complete list it received from Get.
///
/// The type carries the owner's own environment entries, never a Space Vault
/// credential. Its `Debug` output keeps the command, arguments, and working
/// directory but redacts every environment value, so a trailing log cannot
/// leak one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ComputerMcpServerConfig {
    /// The server's configured name.
    pub name: String,
    /// The executable to start.
    pub command: String,
    /// The arguments passed to `command`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Environment entries for this server only. These are the owner's local
    /// configuration, never a Space Vault credential.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The working directory to start the server in; absent uses the daemon's
    /// Workspace when one is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// How long the server may sit idle before its process group is stopped;
    /// absent uses the default idle window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idle_timeout_secs: Option<u64>,
    /// Total time the server may take to start and finish its tool listing;
    /// absent uses the default startup window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub startup_timeout_secs: Option<u64>,
    /// How long one tool call may take; absent uses the default call window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub call_timeout_secs: Option<u64>,
}

/// The strict client-to-Space request shape for one Computer-local MCP server.
///
/// This mirrors [`ComputerMcpServerConfig`] field for field, but refuses
/// unknown fields. A Set replaces the complete table, so a typo such as
/// `envz` must fail instead of silently clearing the stored environment. The
/// tolerant [`ComputerMcpServerConfig`] remains the response and channel
/// shape, where a newer writer's extra field is ignored by an older reader.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "state.ts")]
pub struct ComputerMcpServerConfigInput {
    /// The server's configured name.
    pub name: String,
    /// The executable to start.
    pub command: String,
    /// The arguments passed to `command`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Environment entries for this server only. These are the owner's local
    /// configuration, never a Space Vault credential.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The working directory to start the server in; absent uses the daemon's
    /// Working directory when one is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// How long the server may sit idle before its process group is stopped;
    /// absent uses the default idle window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idle_timeout_secs: Option<u64>,
    /// Total time the server may take to start and finish its tool listing;
    /// absent uses the default startup window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub startup_timeout_secs: Option<u64>,
    /// How long one tool call may take; absent uses the default call window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub call_timeout_secs: Option<u64>,
}

impl std::fmt::Debug for ComputerMcpServerConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ComputerMcpServerConfig")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field(
                "env",
                &format_args!("<{} entries redacted>", self.env.len()),
            )
            .field("cwd", &self.cwd)
            .field("idle_timeout_secs", &self.idle_timeout_secs)
            .field("startup_timeout_secs", &self.startup_timeout_secs)
            .field("call_timeout_secs", &self.call_timeout_secs)
            .finish()
    }
}

impl std::fmt::Debug for ComputerMcpServerConfigInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ComputerMcpServerConfigInput")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field(
                "env",
                &format_args!("<{} entries redacted>", self.env.len()),
            )
            .field("cwd", &self.cwd)
            .field("idle_timeout_secs", &self.idle_timeout_secs)
            .field("startup_timeout_secs", &self.startup_timeout_secs)
            .field("call_timeout_secs", &self.call_timeout_secs)
            .finish()
    }
}

impl From<ComputerMcpServerConfigInput> for ComputerMcpServerConfig {
    fn from(input: ComputerMcpServerConfigInput) -> Self {
        Self {
            name: input.name,
            command: input.command,
            args: input.args,
            env: input.env,
            cwd: input.cwd,
            idle_timeout_secs: input.idle_timeout_secs,
            startup_timeout_secs: input.startup_timeout_secs,
            call_timeout_secs: input.call_timeout_secs,
        }
    }
}

/// One picture a screenshot or Computer MCP image result carries.
///
/// The bytes are base64 in the URL-safe alphabet without padding, and the
/// picture stays within the shared JPEG bounds.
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

/// One tool a Computer-local MCP server offers.
///
/// Only the tool's declaration crosses the channel; its command, arguments,
/// and environment never do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolInfo {
    /// The tool's original name in its server.
    pub name: String,
    /// What the tool does.
    #[serde(default)]
    pub description: String,
    /// The JSON schema of the tool's arguments.
    #[serde(default = "empty_json_object")]
    pub input_schema: serde_json::Value,
    /// Whether the server declared the tool changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    /// Whether the server declared the tool changes data.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub destructive_hint: bool,
}

fn empty_json_object() -> serde_json::Value {
    serde_json::json!({"type": "object", "properties": {}})
}

/// One content block of a Computer-local MCP tool result.
///
/// An image is converted to the bounded JPEG [`WirePicture`] the channel
/// already carries, so a large or malformed image can never enlarge a frame
/// past the channel's byte budget. Any other content block becomes text the
/// Space side reports with its kind named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpContentBlock {
    /// One text block.
    Text {
        /// The text.
        text: String,
    },
    /// One inline picture, compressed to the shared picture bounds.
    Image {
        /// The bounded JPEG.
        picture: WirePicture,
    },
}

/// The content one Computer-local MCP tool call returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpToolResult {
    /// The bounded content blocks the server returned.
    pub content: Vec<McpContentBlock>,
    /// Whether the server reported a tool-level error.
    pub is_error: bool,
}

/// How many bytes of the beginning an output keeps.
pub const HEAD_BYTES: usize = 8 * 1024;
/// How many bytes of the end an output keeps.
pub const TAIL_BYTES: usize = 24 * 1024;
/// How many leading bytes `read_file` samples to detect non-text binary files.
pub const BINARY_SNIFF_BYTES: usize = 8 * 1024;
/// The largest file one read returns whole; a larger file keeps a head and tail.
pub const MAX_READ_BYTES: usize = 8 * 1024 * 1024;
/// How many complete stdout bytes a shell result carries to the Space.
const MAX_SHELL_STDOUT_BYTES: usize = 1024 * 1024;

/// Replaces embedded NUL bytes (`'\0'`) with `U+FFFD`.
///
/// Rust strings allow `U+0000` as valid UTF-8, while PostgreSQL `TEXT` columns
/// reject `0x00` outright and several model APIs reject NUL bytes in tool
/// results. Replacing `'\0'` with `U+FFFD` matches `String::from_utf8_lossy`
/// for invalid UTF-8 bytes and avoids allocating on clean text.
#[must_use]
pub fn sanitize_nul(text: String) -> String {
    if text.contains('\0') {
        text.replace('\0', "\u{FFFD}")
    } else {
        text
    }
}

/// Decodes arbitrary command or file bytes as UTF-8, replacing both invalid
/// UTF-8 sequences and embedded NUL bytes (`0x00`) with `U+FFFD`.
#[must_use]
pub fn decode_utf8_lossy(bytes: &[u8]) -> String {
    sanitize_nul(String::from_utf8_lossy(bytes).into_owned())
}

/// Returns whether the leading [`BINARY_SNIFF_BYTES`] sample contains a NUL
/// byte (`0x00`), indicating a non-UTF-8 / binary file.
#[must_use]
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0)
}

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
                stdout: decode_utf8_lossy(stdout.raw()),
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
            text.push_str(&decode_utf8_lossy(&stdout.full()));
            text.push('\n');
        }
        if stderr.total > 0 {
            text.push_str("stderr:\n");
            text.push_str(&decode_utf8_lossy(&stderr.full()));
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
        text.push_str(&decode_utf8_lossy(&stdout_head));
        text.push('\n');
    }
    if !stderr_head.is_empty() {
        text.push_str("stderr:\n");
        text.push_str(&decode_utf8_lossy(&stderr_head));
        text.push('\n');
    }
    let shown =
        (stdout_head.len() + stderr_head.len() + stdout_tail.len() + stderr_tail.len()) as u64;
    let omitted = total.saturating_sub(shown);
    text.push_str(&format!("[... {omitted} bytes omitted ...]\n"));
    if !stdout_tail.is_empty() {
        text.push_str("stdout tail:\n");
        text.push_str(&decode_utf8_lossy(&stdout_tail));
        text.push('\n');
    }
    if !stderr_tail.is_empty() {
        text.push_str("stderr tail:\n");
        text.push_str(&decode_utf8_lossy(&stderr_tail));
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
/// Returns the refusal for an image larger than the read limit, an image the
/// adapter cannot decode, or a non-image binary file whose leading sample
/// contains a NUL byte (`0x00`).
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
    if looks_binary(bytes) {
        return Err(format!(
            "cannot read {shown} as text: binary file ({length} bytes); use a script or tool to inspect it"
        ));
    }
    let output = match tail {
        Some(tail) => join_head_and_tail(bytes, tail, length),
        None => truncate(decode_utf8_lossy(bytes)),
    };

    Ok(FileContent::Text(output))
}

fn join_head_and_tail(head: &[u8], tail: &[u8], length: u64) -> ToolOutput {
    let omitted = length
        .saturating_sub(head.len() as u64)
        .saturating_sub(tail.len() as u64);
    let mut text = decode_utf8_lossy(head);
    text.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
    text.push_str(&decode_utf8_lossy(tail));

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
        ActionResult, ActionStatus, AppAction, AppControlDriver, AppMouseButton,
        BINARY_SNIFF_BYTES, BrowserAction, ComputerMcpServerConfig, ComputerMcpServerConfigInput,
        DEFAULT_TIMEOUT, FileContent, HEAD_BYTES, MAX_READ_BYTES, Picture, PictureFormat,
        ScreenCommand, SecretText, ShellExit, ShellOutcome, ShellOutput, ShellStream, TAIL_BYTES,
        ToolOutput, app_observe_version_refusal, render_file, render_shell, truncate,
    };
    use zeroize::{Zeroize, ZeroizeOnDrop};

    #[test]
    fn the_old_coordinate_scroll_schema_still_round_trips_and_target_scroll_omits_coordinates() {
        let old: AppAction = serde_json::from_value(serde_json::json!({
            "kind": "scroll",
            "x": 10,
            "y": 20,
            "relative": false,
            "delta_x": 0,
            "delta_y": -3
        }))
        .unwrap();
        match old {
            AppAction::Scroll {
                target,
                x,
                y,
                relative,
                delta_x,
                delta_y,
            } => {
                assert_eq!(target, None);
                assert_eq!((x, y), (Some(10), Some(20)));
                assert!(!relative);
                assert_eq!((delta_x, delta_y), (0, -3));
            }
            other => panic!("expected scroll, got {other:?}"),
        }
        let coordinate = AppAction::Scroll {
            target: None,
            x: Some(10),
            y: Some(20),
            relative: false,
            delta_x: 0,
            delta_y: -3,
        };
        let wire = serde_json::to_value(&coordinate).unwrap();
        assert!(
            wire.get("target").is_none(),
            "old daemons see the coordinate form unchanged: {wire}"
        );
        let target = AppAction::Scroll {
            target: Some("@obs-1:e4".to_owned()),
            x: None,
            y: None,
            relative: false,
            delta_x: 1,
            delta_y: 2,
        };
        let wire = serde_json::to_value(&target).unwrap();
        assert_eq!(wire["target"], "@obs-1:e4");
        assert!(wire.get("x").is_none() && wire.get("y").is_none());
        let back: AppAction = serde_json::from_value(wire).unwrap();
        assert_eq!(back, target);
    }

    #[test]
    fn legacy_screen_commands_round_trip_and_the_new_forms_are_explicit() {
        // A v21 daemon still receives the historical unit spelling of
        // `app_windows`; older records keep deserializing to their variants.
        let legacy: ScreenCommand = serde_json::from_str(r#"{"kind":"app_windows"}"#).unwrap();
        assert!(matches!(legacy, ScreenCommand::AppWindows { query: None }));
        assert_eq!(
            serde_json::to_value(&legacy).unwrap(),
            serde_json::json!({"kind":"app_windows"})
        );
        for raw in [
            r#"{"kind":"app_snapshot","window":"w1"}"#,
            r#"{"kind":"app_click","target":"@s:e1"}"#,
            r#"{"kind":"app_type","target":"@s:e1","text":"x"}"#,
            r#"{"kind":"app_type_secret","target":"@s:e1","text":"secret"}"#,
            r#"{"kind":"app_set_value","target":"@s:e1","value":"v"}"#,
            r#"{"kind":"app_scroll","target":"@s:e1","direction":"down","amount":2}"#,
        ] {
            let command: ScreenCommand = serde_json::from_str(raw).unwrap();
            assert!(command.is_app(), "{raw}");
        }

        let observe = ScreenCommand::AppObserve {
            app: Some("app-1".to_owned()),
            window: Some("w1".to_owned()),
            query: Some("Save".to_owned()),
            show_diff: true,
            include_menus: false,
            screenshot: true,
            max_elements: Some(100),
        };
        let encoded = serde_json::to_value(&observe).unwrap();
        assert_eq!(encoded["kind"], "app_observe");
        assert_eq!(
            serde_json::from_value::<ScreenCommand>(encoded).unwrap(),
            observe
        );
        assert!(observe.is_app() && !observe.is_input());

        let act = ScreenCommand::AppAct {
            app: None,
            window: Some("w1".to_owned()),
            action: AppAction::Click {
                target: Some("@obs-1:e2".to_owned()),
                x: None,
                y: None,
                relative: false,
                button: AppMouseButton::Left,
                count: 2,
                modifiers: Vec::new(),
            },
        };
        assert!(act.is_app() && act.is_input());
        assert_eq!(
            serde_json::from_value::<ScreenCommand>(serde_json::to_value(&act).unwrap()).unwrap(),
            act
        );
        let wait = ScreenCommand::AppAct {
            app: None,
            window: None,
            action: AppAction::Wait { ms: 10 },
        };
        assert!(wait.is_app() && !wait.is_input());
        let elapsed = ScreenCommand::AppAct {
            app: None,
            window: None,
            action: AppAction::Show,
        };
        assert!(elapsed.is_input());

        // Secret text is never rendered in Debug.
        let secret = ScreenCommand::AppTypeSecret {
            target: "@s:e1".to_owned(),
            text: "hunter2".into(),
        };
        let debug = format!("{secret:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("[redacted]"), "{debug}");
    }

    #[test]
    fn the_new_application_surface_requires_channel_version_twenty_two() {
        assert!(app_observe_version_refusal(18).is_some());
        let old = app_observe_version_refusal(21).unwrap();
        assert!(
            old.contains("channel version 21") && old.contains("22"),
            "{old}"
        );
        assert!(app_observe_version_refusal(22).is_none());
        assert!(app_observe_version_refusal(23).is_none());
        assert_eq!(
            serde_json::to_value(AppControlDriver::None).unwrap(),
            "none"
        );
        assert_eq!(
            serde_json::to_value(AppControlDriver::DshCua).unwrap(),
            "dsh-cua"
        );
        assert_eq!(
            serde_json::to_value(AppControlDriver::AgentDesktop).unwrap(),
            "agent-desktop"
        );
    }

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

    #[test]
    fn render_file_refuses_non_image_binary_and_sanitizes_late_nul_in_text() {
        // ELF binary, ZIP archive, and UTF-16LE text all carry NUL in the leading sample.
        for (name, bytes) in [
            ("agy", b"\x7fELF\x02\x01\x01\x00rest".as_slice()),
            ("archive.docx", b"PK\x03\x04\x14\x00\x06\x00".as_slice()),
            ("utf16.txt", b"\xff\xfeH\x00i\x00".as_slice()),
        ] {
            let error = render_file(bytes, None, bytes.len() as u64, name, picture)
                .expect_err("binary files must be refused as text");
            assert!(
                error.contains("binary file") && error.contains(name),
                "unexpected error for {name}: {error}"
            );
        }

        // Recognized images whose headers carry 0x00 still decode as pictures
        // rather than tripping the binary text guard.
        let png_with_nul = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let Ok(FileContent::Picture { text, .. }) = render_file(
            png_with_nul,
            None,
            png_with_nul.len() as u64,
            "chart.png",
            picture,
        ) else {
            panic!("PNG header containing 0x00 must still decode as Picture");
        };
        assert!(text.contains("chart.png"), "{text}");

        // Oversized binary (>8 MiB head+tail read) is refused with the real byte count.
        let elf_head = b"\x7fELF\x02\x01\x01\x00payload";
        let big_error = render_file(
            elf_head,
            Some(b"tail"),
            369_959_912,
            "/usr/local/bin/tool",
            picture,
        )
        .expect_err("oversized ELF binary must be refused");
        assert!(
            big_error.contains("369959912 bytes") && big_error.contains("binary file"),
            "{big_error}"
        );

        // Plain empty and UTF-8 text pass untouched.
        let Ok(FileContent::Text(empty)) = render_file(b"", None, 0, "empty.txt", picture) else {
            panic!("empty file is valid text");
        };
        assert_eq!(empty.text, "");

        // An oversized text file with a stray NUL in its tail sanitizes through join_head_and_tail.
        let Ok(FileContent::Text(oversized_text)) = render_file(
            b"clean head\n",
            Some(b"tail\x00end"),
            MAX_READ_BYTES as u64 + 64,
            "huge.log",
            picture,
        ) else {
            panic!("oversized text file with NUL in tail stays readable");
        };
        assert!(oversized_text.truncated);
        assert!(!oversized_text.text.contains('\0'));
        assert!(oversized_text.text.contains("tail\u{FFFD}end"));

        // A predominantly text file with a stray NUL past BINARY_SNIFF_BYTES is sanitized
        // instead of failing or emitting raw 0x00 into PostgreSQL.
        let mut late_nul = vec![b'a'; BINARY_SNIFF_BYTES + 16];
        late_nul[BINARY_SNIFF_BYTES + 4] = 0;
        let Ok(FileContent::Text(rendered)) =
            render_file(&late_nul, None, late_nul.len() as u64, "app.log", picture)
        else {
            panic!("text file with late NUL stays readable");
        };
        assert!(!rendered.text.contains('\0'));
        assert!(rendered.text.contains('\u{FFFD}'));
    }

    #[test]
    fn render_shell_and_action_result_replace_nul_bytes_with_replacement_char() {
        // Small shell output with binary NULs keeps surrounding readable text.
        let mut stdout = ShellStream::new();
        let mut stderr = ShellStream::new();
        stdout.push(b"file: ELF 64-bit\n\x7fELF\x02\x00\x00tail");
        stderr.push(b"warn\x00msg");
        let outcome = ShellOutcome {
            exit: ShellExit::Code(0),
            ..ShellOutcome::default()
        };
        let rendered = render_shell(&stdout, &stderr, &outcome, DEFAULT_TIMEOUT);
        assert!(!rendered.text.contains('\0'));
        assert!(rendered.text.contains("file: ELF 64-bit"));
        assert!(rendered.text.contains("\u{FFFD}\u{FFFD}tail"));
        assert!(rendered.text.contains("warn\u{FFFD}msg"));
        let shell = rendered.shell.expect("complete shell output present");
        assert!(!shell.stdout.contains('\0'));
        assert!(shell.stdout.contains("\u{FFFD}\u{FFFD}tail"));

        // Truncated head+tail shell output also eliminates NUL from every slice.
        let mut big_out = ShellStream::new();
        big_out.push(b"head\x00part");
        big_out.push(&vec![b'x'; HEAD_BYTES + TAIL_BYTES]);
        big_out.push(b"end\x00tail");
        let big = render_shell(&big_out, &ShellStream::new(), &outcome, DEFAULT_TIMEOUT);
        assert!(big.truncated);
        assert!(!big.text.contains('\0'));
        assert!(big.text.contains("head\u{FFFD}part"));
        assert!(big.text.contains("end\u{FFFD}tail"));

        // ActionResult::sanitize_nul cleans legacy/untrusted results uniformly.
        let dirty = ActionResult {
            status: ActionStatus::Failed,
            output: ToolOutput {
                text: "out\0here".to_owned(),
                truncated: false,
                omitted_bytes: 0,
                shell: Some(Box::new(ShellOutput {
                    exit_code: Some(1),
                    stdout_sha256: String::new(),
                    stdout: "raw\0out".to_owned(),
                    stdout_truncated: false,
                    stdout_complete: true,
                })),
            },
            error: Some("err\0msg".to_owned()),
        };
        let clean = dirty.sanitize_nul();
        assert_eq!(clean.output.text, "out\u{FFFD}here");
        assert_eq!(clean.output.shell.unwrap().stdout, "raw\u{FFFD}out");
        assert_eq!(clean.error.as_deref(), Some("err\u{FFFD}msg"));
    }

    #[test]
    fn secret_text_zeroizes_in_place_and_keeps_the_wire_as_a_plain_string() {
        fn clearing<T: Zeroize + ZeroizeOnDrop + Clone>() {}
        clearing::<SecretText>();

        let mut secret = SecretText::from("correct-horse");
        assert_eq!(secret.as_str(), "correct-horse");
        assert_eq!(
            serde_json::to_string(&secret).expect("serializes"),
            "\"correct-horse\""
        );
        let parsed: SecretText = serde_json::from_str("\"battery-staple\"").expect("decodes");
        assert_eq!(parsed.as_str(), "battery-staple");
        assert_eq!(format!("{secret:?}"), "[redacted]");

        let command = ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e2".to_owned(),
                text: secret.clone(),
            },
        };
        let debug = format!("{command:?}");
        assert!(!debug.contains("correct-horse"), "{debug}");
        let wire = serde_json::to_value(&command).expect("serializes");
        assert_eq!(wire["action"]["text"], "correct-horse");
        assert!(
            serde_json::from_value::<ScreenCommand>(wire)
                .expect("decodes")
                .is_input()
        );

        let clone = secret.clone();
        secret.zeroize();
        assert!(secret.as_str().is_empty(), "zeroize clears this owner");
        assert_eq!(clone.as_str(), "correct-horse", "clones own their own copy");
        let mut clone = clone;
        clone.zeroize();
        assert!(clone.as_str().is_empty());
    }

    #[test]
    fn a_mcp_config_request_refuses_unknown_fields_while_a_response_ignores_them() {
        let typed_unknown = serde_json::json!({
            "name": "echo",
            "command": "node",
            "envz": {"API_KEY": "abc"},
        });
        let refused = serde_json::from_value::<ComputerMcpServerConfigInput>(typed_unknown.clone())
            .expect_err("a request typo must not silently clear a field");
        assert!(
            refused.to_string().contains("unknown field"),
            "the refusal names the unknown field: {refused}"
        );
        let tolerant: ComputerMcpServerConfig = serde_json::from_value(typed_unknown)
            .expect("a response ignores a field a newer writer added");
        assert_eq!(tolerant.name, "echo");

        let input: ComputerMcpServerConfigInput = serde_json::from_value(serde_json::json!({
            "name": "echo",
            "command": "node",
            "env": {"API_KEY": "abc"},
        }))
        .expect("a complete request decodes");
        let config: ComputerMcpServerConfig = input.into();
        assert_eq!(config.env["API_KEY"], "abc");
        let debug = format!("{config:?}");
        assert!(!debug.contains("abc"), "{debug}");
    }
}
