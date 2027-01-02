//! The Computer vocabulary a Bot's loop speaks.
//!
//! A Computer is reached only through the [`ComputerRuntime`] seam: an action
//! is a value, its result is a value, and the loop never runs a shell or
//! touches a Bot's files itself. The types here are plain data and one port
//! trait, so the loop stays a pure domain crate that does not link an I/O
//! adapter. The local process runtime lives in `neha-computer`, while other
//! adapters (such as the SSH Computer) implement the seam outside the domain.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::usage::Usage;

mod text_file;

pub use crate::record::ShellOutput;
pub use crate::vault::SecretString as SecretText;
pub use text_file::{
    DEFAULT_READ_LIMIT, MAX_READ_LIMIT, MAX_READ_LINE_CHARS, MAX_READ_OUTPUT_BYTES,
    MAX_READ_SCAN_BYTES, TextEditResult, TextReadWindow, apply_text_edit,
};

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

/// Stable error token emitted when a native desktop-app action yields because
/// the User interacted with the target window since the last observation.
///
/// Shared across the Computer daemon, the Space runtime, and the web client
/// (exported via `neha-wire`) so cooperative-yield detection stays one contract.
pub const USER_ACTIVE_ERROR_CODE: &str = "USER_ACTIVE";

/// Returns whether a failed `app_act` error string carries [`USER_ACTIVE_ERROR_CODE`]
/// as a standalone token (at start or word boundary, followed by `:`, end, or whitespace).
#[must_use]
pub fn is_user_active_error(error: &str) -> bool {
    let token = USER_ACTIVE_ERROR_CODE;
    let bytes = error.as_bytes();
    let mut offset = 0;
    while let Some(pos) = error[offset..].find(token) {
        let start = offset + pos;
        let end = start + token.len();
        let before_ok = start == 0 || {
            let prev = bytes[start - 1];
            !(prev.is_ascii_alphanumeric() || prev == b'_')
        };
        let after_ok = end == bytes.len() || bytes[end] == b':' || bytes[end].is_ascii_whitespace();
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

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

/// One document operation a Bot asks its Computer to run.
///
/// The paths stay exactly as the Model wrote them: the Computer resolves the
/// input under its read rules and writes the output under its write rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocumentOperation {
    /// Renders pages, slides, or worksheet areas as bounded images.
    Render {
        /// The input file path.
        input: String,
        /// The 1-based page or slide numbers to render.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pages: Option<Vec<u32>>,
        /// The exact worksheet name to render.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sheet: Option<String>,
        /// The A1 range inside `sheet`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<String>,
        /// The raster resolution in DPI.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dpi: Option<u32>,
    },
    /// Converts an Office or OpenDocument input to another format.
    Convert {
        /// The input file path.
        input: String,
        /// The target format.
        format: String,
        /// The destination path; absent keeps the input unchanged beside it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// The exact worksheet name for a CSV export.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sheet: Option<String>,
    },
    /// Recalculates a workbook and saves it with refreshed cached values.
    Recalculate {
        /// The input workbook path.
        input: String,
        /// The output workbook format.
        format: String,
        /// The destination path; absent writes a recalculated copy beside it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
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
        /// Optional 1-based first line to return for text files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
        /// Optional maximum number of lines to return for text files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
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
    /// Edits an existing UTF-8 text file in place by replacing exact literal text.
    EditFile {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
        /// Non-empty literal text to replace.
        old_string: String,
        /// Literal replacement text; empty deletes the match.
        new_string: String,
        /// Replace all matches instead of requiring one unique match.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace_all: bool,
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
    /// Renders, converts, or recalculates a document on this Computer.
    Document {
        /// The document operation.
        operation: DocumentOperation,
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
    /// Model-billable usage the action itself incurred, such as a Space-served
    /// `web_search` request.
    ///
    /// The loop folds this into the step it records, so the Run's usage
    /// summary and its billing ledger agree. The value is transient: an
    /// adapter leaves it at zero, and its default keeps records written
    /// before the field existed readable. It is boxed so the transient field
    /// keeps [`ActionResult`] under the `result_large_err` lint threshold for
    /// the adapters that return `Result<_, ActionResult>`.
    #[serde(default)]
    pub usage: Box<Usage>,
}

impl ActionResult {
    /// Builds a successful result.
    #[must_use]
    pub fn succeeded(output: ToolOutput) -> Self {
        Self {
            status: ActionStatus::Succeeded,
            output,
            error: None,
            usage: Box::new(Usage::default()),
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
            usage: Box::new(Usage::default()),
        }
    }

    /// Returns this result carrying the usage the action itself incurred.
    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = Box::new(usage);
        self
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

    /// Takes every picture the last action returned, when it made any.
    ///
    /// Most actions make at most one picture; a document render may return
    /// several. A runtime that keeps a single-picture slot answers with that
    /// one, so a caller never has to know which kind of action produced it.
    fn take_pictures(&self) -> Vec<Picture> {
        self.take_picture().into_iter().collect()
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
    /// The JPEG bytes, shared cheaply when the picture is cloned.
    pub bytes: Arc<[u8]>,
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
    /// Blindly fills a Vault secret into a control on an HTTPS page, or on an
    /// approved non-card `http://` page.
    FillSecret {
        /// The control's `@eN` ref.
        target: String,
        /// The unsealed secret text; never echoed or logged.
        text: SecretText,
        /// Whether the Space explicitly authorized a non-card fill on a valid
        /// `http://` page after one-time User confirmation. Defaults to `false`
        /// so N-1 daemons and every HTTPS fill stay wire-identical and fail-closed.
        #[serde(default, skip_serializing_if = "is_false")]
        allow_http: bool,
        /// Exact page origin pinned by the User's one-time HTTP approval.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_origin: Option<String>,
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
            Self::FillSecret {
                target,
                allow_http,
                expected_origin,
                ..
            } => f
                .debug_struct("FillSecret")
                .field("target", target)
                .field("allow_http", allow_http)
                .field("expected_origin", expected_origin)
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
    /// name, bundle id, pid, window id, or title contains it.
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
    AppTypeSecret {
        target: String,
        text: SecretText,
        /// The canonical application identity the Space authorized for this
        /// call; `None` from an older Space skips the daemon's re-check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorized_app_id: Option<String>,
    },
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
        /// Whether the Space also wants a bounded preview for its window strip.
        /// Older Spaces omit this and keep the Model-only behavior.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        preview: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_elements: Option<u32>,
        /// The canonical application identity the Space authorized for this
        /// observation; `None` from an older Space skips the daemon's re-check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorized_app_id: Option<String>,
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
        /// The canonical application identity the Space authorized for this
        /// batch; `None` from an older Space skips the daemon's re-check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorized_app_id: Option<String>,
        /// Whether the Space's User allowed this batch to bring the
        /// application to the foreground. Ignored without `authorized_app_id`,
        /// so an older Space keeps its previous behavior.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_foreground: bool,
        /// Whether the Space also wants a bounded preview after a successful
        /// action. Older Spaces omit this and keep the Model-only behavior.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        preview: bool,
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
            Self::AppTypeSecret {
                target,
                authorized_app_id,
                ..
            } => f
                .debug_struct("AppTypeSecret")
                .field("target", target)
                .field("text", &"[redacted]")
                .field("authorized_app_id", authorized_app_id)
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
                preview,
                max_elements,
                authorized_app_id,
            } => f
                .debug_struct("AppObserve")
                .field("app", app)
                .field("window", window)
                .field("query", query)
                .field("show_diff", show_diff)
                .field("include_menus", include_menus)
                .field("screenshot", screenshot)
                .field("preview", preview)
                .field("max_elements", max_elements)
                .field("authorized_app_id", authorized_app_id)
                .finish(),
            Self::AppAct {
                app,
                window,
                action,
                authorized_app_id,
                allow_foreground,
                preview,
            } => f
                .debug_struct("AppAct")
                .field("app", app)
                .field("window", window)
                .field("action", action)
                .field("authorized_app_id", authorized_app_id)
                .field("allow_foreground", allow_foreground)
                .field("preview", preview)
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
    /// The v1.4.1 external `agent-desktop` CLI.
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

/// The real application and window one app tool call targets, resolved from
/// the live handle metadata a Computer reported.
///
/// It never carries an internal handle such as `app-1`, a raw window id, or an
/// observation id: only display-safe identity travels to summaries and cards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAppTarget {
    /// The deterministic identity used for per-application consent.
    pub canonical_app_id: String,
    /// The application's display name, as its window list reported it.
    pub app_name: String,
    /// The window title, when the call named one.
    pub window_title: Option<String>,
    /// Whether an `app_act` batch contains `activate`, which takes focus.
    pub has_activate: bool,
}

/// The refusal code a daemon returns when an application command targets an
/// application other than the one the Space authorized.
pub const APP_NOT_AUTHORIZED_CODE: &str = "APP_NOT_AUTHORIZED";

/// The refusal code a daemon returns when an `app_act` batch tries to bring an
/// application to the foreground without the User's foreground consent.
pub const FOREGROUND_NOT_ALLOWED_CODE: &str = "FOREGROUND_NOT_ALLOWED";

/// Why Neha refuses to read or operate a password manager or credential app.
///
/// The same sentence travels as the daemon's `PROTECTED_APP` refusal, the
/// Space's pre-dispatch refusal, and the planner's refusal reason.
pub const PROTECTED_APP_REFUSAL: &str =
    "Neha never reads or operates password managers or credential apps";

/// Why an application command is refused when its target cannot be resolved
/// to one real application.
pub const APP_TARGET_UNKNOWN_REFUSAL: &str =
    "the target application could not be resolved; call app_windows again and retry";

/// Why an application command is refused when the User has not authorized the
/// application yet.
pub const APP_NOT_GRANTED_REFUSAL: &str =
    "the user has not allowed Neha to control this application";

/// Why an `activate` action is refused when the User has not allowed this
/// application to take the foreground.
pub const FOREGROUND_REFUSAL: &str =
    "the user has not allowed Neha to bring this application to the foreground";

/// Derives the deterministic identity of one application.
///
/// A non-empty bundle id (lower-cased) wins, because it names the same
/// application across locales and display names. Otherwise a non-empty
/// executable path answers by its lower-cased base name, split on `/` and
/// `\`. Otherwise the normalized display name answers, prefixed with `name:`
/// so the families never collide; an empty name becomes `name:unknown`.
#[must_use]
pub fn canonical_app_id_for(
    bundle_id: Option<&str>,
    executable: Option<&str>,
    app_name: &str,
) -> String {
    if let Some(bundle) = bundle_id.map(str::trim).filter(|bundle| !bundle.is_empty()) {
        return bundle.to_lowercase();
    }
    if let Some(base) = executable
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .map(str::trim)
        .filter(|base| !base.is_empty())
    {
        return base.to_lowercase();
    }
    let normalized = app_name
        .trim()
        .to_lowercase()
        .split(|ch: char| ch.is_whitespace() || ch.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if normalized.is_empty() {
        "name:unknown".to_owned()
    } else {
        format!("name:{normalized}")
    }
}

/// Derives the deterministic identity of one application from the identity a
/// Space knew before executable paths were reported.
#[must_use]
pub fn canonical_app_id(bundle_id: Option<&str>, app_name: &str) -> String {
    canonical_app_id_for(bundle_id, None, app_name)
}

/// Returns why Neha refuses to read or operate one application when its
/// identity names a password manager or credential app, or `None` for an
/// ordinary application.
///
/// Matching is case-insensitive: bundle ids are compared exactly except the
/// 1Password, Dashlane, and LastPass families, which match by prefix;
/// executable names are compared by their lower-cased base name; display
/// names are compared after trimming and lower-casing.
#[must_use]
pub fn protected_credential_app(
    bundle_id: Option<&str>,
    executable: Option<&str>,
    app_name: &str,
) -> Option<&'static str> {
    fn protected_bundle(bundle: &str) -> bool {
        matches!(
            bundle,
            "com.apple.keychainaccess"
                | "com.apple.passwords"
                | "com.apple.securityagent"
                | "com.bitwarden.desktop"
                | "org.keepassxc.keepassxc"
                | "in.sinew.walletx"
                | "me.proton.pass.electron"
                | "com.keepersecurity.passwordmanager"
                | "com.strongboxsafe.strongbox"
                | "com.siber.roboform"
        ) || bundle.starts_with("com.1password.")
            || bundle.starts_with("com.agilebits.onepassword")
            || bundle.starts_with("com.dashlane.")
            || bundle.starts_with("com.lastpass.")
            || bundle.starts_with("com.keepassium.")
            || bundle.starts_with("ch.protonpass.")
            || bundle.starts_with("com.nordpass.")
            || bundle.starts_with("in.sinew.enpass")
    }
    fn protected_executable(executable: &str) -> bool {
        let base = executable.rsplit(['/', '\\']).next().unwrap_or(executable);
        let base = base.trim().to_lowercase();
        let base = base.strip_suffix(".exe").unwrap_or(&base);
        matches!(
            base,
            "1password"
                | "bitwarden"
                | "keepassxc"
                | "keepass"
                | "credwiz"
                | "credentialuibroker"
                | "dashlane"
                | "lastpass"
                | "seahorse"
                | "kwalletmanager"
                | "kwalletmanager5"
                | "enpass"
                | "protonpass"
                | "proton-pass"
                | "nordpass"
                | "keeper"
                | "roboform"
                | "strongbox"
                | "keepassium"
        ) || base.starts_with("1password")
    }
    fn protected_name(name: &str) -> bool {
        let name = name.trim().to_lowercase();
        matches!(
            name.as_str(),
            "keychain access"
                | "passwords"
                | "securityagent"
                | "1password"
                | "1password 7"
                | "bitwarden"
                | "keepassxc"
                | "keepass"
                | "dashlane"
                | "lastpass"
                | "credential manager"
                | "credential ui broker"
                | "passwords and keys"
                | "kwalletmanager"
                | "enpass"
                | "proton pass"
                | "nordpass"
                | "keeper"
                | "roboform"
                | "strongbox"
                | "keepassium"
                // Localized display names of the same credential apps on a
                // macOS or Windows whose interface language is Chinese. The
                // helper-reported bundle id or executable name wins when it
                // exists; this covers the legacy driver, which reports only a
                // display name.
                | "钥匙串访问"
                | "密码"
                | "凭据管理器"
        )
    }
    let protected = bundle_id
        .map(|bundle| protected_bundle(bundle.trim().to_lowercase().as_str()))
        .unwrap_or(false)
        || executable.is_some_and(protected_executable)
        || protected_name(app_name);
    protected.then_some(PROTECTED_APP_REFUSAL)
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
    /// The natural-language conversation a recognized coding agent had.
    ///
    /// Only a process driven by one of the six coding agents answers this
    /// view; the reply carries the reduced turn and no raw stream bytes.
    Conversation,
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
        /// The first stdout byte the caller has not seen, or `None` to
        /// continue from the Space's current model cursor.
        stdout_cursor: Option<u64>,
        /// The first stderr byte the caller has not seen, or `None` to
        /// continue from the Space's current model cursor.
        stderr_cursor: Option<u64>,
        /// How long the answer may wait for output or exit, in milliseconds.
        wait_ms: u64,
        /// Whether to wait until the process exits (or `wait_ms` expires).
        wait_for_exit: bool,
        /// Whether to answer the raw streams or the rendered screen.
        view: ProcessReadView,
        /// Rearm or spend a one-shot silence watch; zero disarms it.
        watch_idle_secs: Option<u32>,
        /// Optional Space-computed upper bound for the re-armed silence watch,
        /// in seconds (used for adaptive backoff on long-running sessions).
        watch_max_secs: Option<u32>,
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
        /// Optional Space-computed upper bound for the re-armed silence watch,
        /// in seconds (used for adaptive backoff on long-running sessions).
        watch_max_secs: Option<u32>,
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
    /// Path on this Computer to the full stream spill file when older bytes
    /// were evicted past the in-memory ring buffer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_output_path: Option<String>,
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
    /// The reduced coding conversation, when this answer is a conversation
    /// read.
    ///
    /// Absent on every other view and on a Computer that predates the
    /// conversation channel version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<crate::coding_conversation::CodingConversationTurn>,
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

fn is_false(value: &bool) -> bool {
    !*value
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
/// The longest adaptive maximum wait window a Space-driven silence watch
/// re-arm may request across repeated automatic wakes, in seconds.
pub const MAX_ADAPTIVE_WATCH_MAX_SECS: u32 = 3_600;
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
/// The Space accepts every version in [`MIN_CHANNEL_VERSION`]..=[`CHANNEL_VERSION`]
/// on a working channel, so a Computer on an older compatible version stays
/// online with only the capabilities that version lacks refused. Version 28
/// adds the maintenance handshake (`HostFrame::Welcome` metadata and
/// `HostFrame::HelloRejected`), the permanent `update_only` maintenance
/// channel, and update capability and status reporting. Version 29 adds the
/// remote update frames (`HostFrame::ApplyUpdate` and
/// `DeviceFrame::UpdateProgress`) and the update engine; a Space must never
/// send those frames to a Computer that speaks an older version. Version 30
/// adds `WireAction::Document` and `DeviceFrame::DocumentResult`; a Space must
/// keep document actions away from a Computer that speaks an older version.
///
/// Earlier versions, in order: 6 screen actions; 7 viewer control;
/// 8 the held screen lease; 9 the screen control generation; 10 the target
/// Computer's path style and named working directory; 11 screen capability and
/// platform permission observations; 12 `HostFrame::Cancel`; 13
/// `HostFrame::Action::secret_files`; 14 managed process and PTY sessions; 16
/// `ScreenCommand::TypeSecret` and `ScreenCommand::AppTypeSecret`; 17 optional
/// `cwd` and `wait_for_exit` and retirement of `AccessFrame::cli_bridges`; 18
/// persistent background sessions, the rendered terminal screen, the one-shot
/// silence watch, and `HostFrame::ProcessPeek`; 19 explicit native Local
/// execution (`sandbox: false` and `read_isolation: None`); 20 unified control
/// input (`ControlEvent::Text`, the horizontal wheel axis, the greeting
/// capability bits, and `DeviceFrame::ControlRejected`); 21 the Run's working
/// directory on `HostFrame::Write` and the Hosted screen size frames; 22 the
/// resident Local application-control surface (`app_observe`/`app_act`,
/// `AppWindows`'s query, and [`AppControlDriver`]); 23 Computer-local MCP
/// (`HostFrame::McpList`/`McpCall` and `DeviceFrame::McpTools`/`McpResult`);
/// 24 the Hosted browser semantic tools and the horizontal screen scroll axis;
/// 25 working-directory management (`bot_folder`, `SetWorkspace`/
/// `WorkspaceUpdated`, and `ensure_shared`); 26 `WireAction::AppendFile`;
/// 27 owner-editable Computer MCP configuration (`HostFrame::McpConfigGet`/
/// `McpConfigSet`, `DeviceFrame::McpConfig`, `McpInventoryUpdated`) and
/// `HostFrame::RemoveEmptyBotDir`; 29 the remote update protocol; 30
/// `WireAction::Document`/`DeviceFrame::DocumentResult`; 31 the coding
/// conversation read (`ProcessReadView::Conversation` and
/// `ProcessReply::conversation`); 32 the per-application authorization fields
/// on `AppObserve`/`AppAct`/`AppTypeSecret` (`authorized_app_id` and
/// `allow_foreground`).
pub const CHANNEL_VERSION: u32 = 32;

/// The oldest Computer channel version this Space accepts on a working channel.
///
/// A Computer on an older version is not silently treated as current: it is
/// either placed on the permanent `update_only` maintenance channel (when it
/// speaks the maintenance protocol) or refused with an upgrade message.
pub const MIN_CHANNEL_VERSION: u32 = 27;

/// The oldest Space channel version a Local Computer can negotiate down to.
///
/// Matches the metadata handshake baseline (version 28), so a newer Local
/// Computer stays working with an older Space inside the shared window instead
/// of failing closed on every incremental release.
pub const MIN_SPACE_CHANNEL_VERSION: u32 = 28;

/// The oldest channel version that speaks the permanent `update_only`
/// maintenance protocol.
///
/// A Computer below [`MIN_CHANNEL_VERSION`] but at or above this version gets
/// only heartbeats and update frames, so it can still receive an update
/// without being allowed to carry work it may not understand. Computers older
/// than this baseline never understood `update_only` and are closed with a
/// readable upgrade message.
pub const MAINTENANCE_PROTOCOL_MIN_VERSION: u32 = 29;

/// The channel version that introduced Computer MCP tools.
pub const COMPUTER_MCP_CHANNEL_VERSION: u32 = 23;
/// The channel version that introduced working-directory management.
pub const WORKSPACE_MANAGEMENT_CHANNEL_VERSION: u32 = 25;
/// The channel version that introduced `WireAction::AppendFile`.
pub const APPEND_FILE_CHANNEL_VERSION: u32 = 26;
/// The channel version that introduced the remote update protocol.
pub const REMOTE_UPDATE_CHANNEL_VERSION: u32 = 29;
/// The channel version that introduced document tools
/// (`WireAction::Document` and `DeviceFrame::DocumentResult`).
pub const DOCUMENT_ENGINE_CHANNEL_VERSION: u32 = 30;
/// The channel version that introduced the coding conversation read
/// (`ProcessReadView::Conversation` and the reduced turn on `ProcessReply`).
pub const CODING_CONVERSATION_CHANNEL_VERSION: u32 = 31;
/// The channel version that introduced the per-application authorization
/// fields (`authorized_app_id` and `allow_foreground`) on application
/// commands.
pub const APP_AUTH_CHANNEL_VERSION: u32 = 32;

/// Capability name for Computer-local MCP tools.
pub const COMPUTER_MCP_CAPABILITY: &str = "computer_mcp";
/// Capability name for working-directory management (`SetWorkspace` and the
/// workspace field).
pub const WORKSPACE_MANAGEMENT_CAPABILITY: &str = "workspace_management";
/// Capability name for `WireAction::AppendFile`.
pub const APPEND_FILE_CAPABILITY: &str = "append_file";
/// Capability name for remote updates (`ApplyUpdate` / `UpdateProgress`).
pub const REMOTE_UPDATE_CAPABILITY: &str = "remote_update";
/// Capability name reporting that a Desktop-managed daemon's shell can install
/// a Space-triggered update itself and report its progress back.
pub const DESKTOP_REMOTE_INSTALL_CAPABILITY: &str = "desktop_remote_install";
/// Capability name for document tools (`WireAction::Document` /
/// `DeviceFrame::DocumentResult`).
pub const DOCUMENT_ENGINE_CAPABILITY: &str = "document_engine";
/// Capability name for reading coding-agent conversations
/// (`ProcessReadView::Conversation` / `ProcessReply::conversation`).
pub const CODING_CONVERSATION_CAPABILITY: &str = "coding_conversation";
/// Capability name for reading a coding agent's historical native transcript
/// slice (`HostFrame::CodingTranscriptSlice`).
pub const CODING_TRANSCRIPT_CAPABILITY: &str = "coding_transcript";
/// Capability name for the per-application authorization fields on
/// `AppObserve`/`AppAct`/`AppTypeSecret` (`authorized_app_id` and
/// `allow_foreground`).
pub const APP_AUTH_CAPABILITY: &str = "app_auth";
/// Capability name for `read_file` line windowing (`offset`/`limit`) and
/// `WireAction::EditFile`.
pub const FILE_EDIT_WINDOW_CAPABILITY: &str = "file_edit_window";
/// Capability name for live background-process limit changes
/// (`HostFrame::SetMaxBackgroundProcesses` and the greeting's
/// `max_background_processes` fields).
pub const MAX_BACKGROUND_PROCESSES_CAPABILITY: &str = "max_background_processes";
/// The smallest background-process limit a Computer accepts.
pub const MIN_MAX_BACKGROUND_PROCESSES: usize = 1;
/// The largest background-process limit a Computer accepts.
pub const MAX_MAX_BACKGROUND_PROCESSES: usize = 100;
/// Capability name reporting that a Hosted Worker's image provides the
/// screen server (`Xvnc`) a Bot surfaces through.
pub const WORKER_HAS_SCREEN_CAPABILITY: &str = "has_screen";
/// Capability name reporting that a Hosted Worker's image provides
/// `chromium`.
pub const WORKER_HAS_BROWSER_CAPABILITY: &str = "has_browser";
/// Capability name reporting that a Hosted Worker's image provides
/// `soffice` for document rendering and conversion.
pub const WORKER_HAS_LIBREOFFICE_CAPABILITY: &str = "has_libreoffice";
/// Capability name reporting that a Hosted Worker's image provides an
/// office Python interpreter (`NEHA_OFFICE_PYTHON`).
pub const WORKER_HAS_OFFICE_PYTHON_CAPABILITY: &str = "has_office_python";

/// Every optional channel capability this build recognizes and its legacy
/// channel-version floor, when one existed before capability advertisement.
///
/// Future additive capabilities leave their legacy floor as `None` so they are
/// gated solely by explicit advertisement without bumping [`CHANNEL_VERSION`].
const KNOWN_CHANNEL_CAPABILITIES: [(&str, Option<u32>); 10] = [
    (COMPUTER_MCP_CAPABILITY, Some(COMPUTER_MCP_CHANNEL_VERSION)),
    (
        WORKSPACE_MANAGEMENT_CAPABILITY,
        Some(WORKSPACE_MANAGEMENT_CHANNEL_VERSION),
    ),
    (APPEND_FILE_CAPABILITY, Some(APPEND_FILE_CHANNEL_VERSION)),
    (
        REMOTE_UPDATE_CAPABILITY,
        Some(REMOTE_UPDATE_CHANNEL_VERSION),
    ),
    (
        DOCUMENT_ENGINE_CAPABILITY,
        Some(DOCUMENT_ENGINE_CHANNEL_VERSION),
    ),
    (
        CODING_CONVERSATION_CAPABILITY,
        Some(CODING_CONVERSATION_CHANNEL_VERSION),
    ),
    (CODING_TRANSCRIPT_CAPABILITY, None),
    (FILE_EDIT_WINDOW_CAPABILITY, None),
    (MAX_BACKGROUND_PROCESSES_CAPABILITY, None),
    (APP_AUTH_CAPABILITY, Some(APP_AUTH_CHANNEL_VERSION)),
];

/// Facts a Computer reports in its Hello without advertising a negotiated
/// channel feature.
///
/// A Hosted Worker's user-space tools and a Desktop-managed shell's remote
/// install support are facts, not channel-version features: a missing name
/// means either an older daemon or an image/shell without the capability, and
/// neither is a protocol defect. They stay out of
/// [`KNOWN_CHANNEL_CAPABILITIES`] so they never count as a missing known
/// capability or an advertised Space feature.
const REPORTED_FACT_CAPABILITIES: [&str; 5] = [
    WORKER_HAS_SCREEN_CAPABILITY,
    WORKER_HAS_BROWSER_CAPABILITY,
    WORKER_HAS_LIBREOFFICE_CAPABILITY,
    WORKER_HAS_OFFICE_PYTHON_CAPABILITY,
    DESKTOP_REMOTE_INSTALL_CAPABILITY,
];

/// Human-facing refusal when a Space asks a Local Computer to install an older
/// build than it already runs.
pub const UPDATE_DOWNGRADE_REFUSAL: &str =
    "Neha on this computer is already newer than the version this Space offered.";

/// How a Local Computer's Neha compares with the connected Space's version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum ComputerUpdateStatus {
    /// The Computer is online and matches the Space's target version.
    UpToDate,
    /// The Computer is online and can run, but is behind the Space's target.
    UpdateAvailable,
    /// The Computer must update before it can carry work again.
    UpdateRequired,
    /// The Computer runs a newer channel than this Space understands.
    SpaceOutdated,
    /// An update is currently being applied to the Computer.
    Updating,
}

/// One stage of an update being applied to a Local Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum UpdateStage {
    /// The Space accepted the update and queued it for the Computer.
    Queued,
    /// The Computer is waiting for its active Runs to finish.
    WaitingForIdle,
    /// The Computer is downloading the release artifact.
    Downloading,
    /// The Computer is checking the manifest signature and artifact digests.
    Verifying,
    /// The Computer is extracting and replacing its executable.
    Installing,
    /// The Computer is restarting into the new executable.
    Restarting,
    /// The new executable connected and reported success.
    Succeeded,
    /// The new executable failed its handshake and the old one was restored.
    RolledBack,
    /// The update failed and the Computer stayed on its previous executable.
    Failed,
}

impl UpdateStage {
    /// Whether this stage ends the update request.
    ///
    /// A terminal stage is the last progress frame a Computer sends for one
    /// request: `Succeeded` means the new executable completed its handshake,
    /// `RolledBack` means it did not and the previous executable was restored,
    /// and `Failed` means nothing was replaced. Every other stage is followed
    /// by another frame.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::RolledBack | Self::Failed)
    }
}

/// The device-local desktop power tiers a Desktop-managed Computer reported.
///
/// Both booleans describe whether that tier is actively preventing sleep right
/// now; a battery pause or a switch that is off reports false.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct DesktopPowerState {
    /// Whether the keep-awake tier is preventing app suspension.
    #[serde(default)]
    pub keep_awake: bool,
    /// Whether the prevent-auto-lock tier is keeping the display awake.
    #[serde(default)]
    pub prevent_auto_lock: bool,
}

/// The latest update stage and optional detail a Computer reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ComputerUpdateProgress {
    /// The stage the Computer reported.
    pub stage: UpdateStage,
    /// How far a transfer or install has progressed, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub progress_pct: Option<u8>,
    /// A short human-readable detail, such as an update failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub message: Option<String>,
}

/// Why a Local Computer cannot update itself through the Space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum UpdateUnavailableReason {
    /// Installed through a package manager the Space never takes over.
    PackageManager,
    /// The executable's directory is not writable by the daemon.
    ReadOnlyBinary,
    /// A development build that must be replaced explicitly by its owner.
    DevBuild,
    /// The platform has no supported self-update path.
    UnsupportedPlatform,
    /// A daemon too old to report or apply remote updates.
    LegacyDaemon,
}

/// How one Local Computer can receive an update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComputerUpdateCapability {
    /// The daemon can replace itself after the Space sends the update.
    OneClick,
    /// The machine's Desktop shell updates the app and its bundled Computer.
    DesktopApp,
    /// The owner must update this machine themselves.
    ManualOnly {
        /// Why the Space cannot update it directly.
        reason: UpdateUnavailableReason,
    },
}

/// One capability a Computer channel version may lack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum ComputerFeature {
    /// Computer-local MCP tools.
    ComputerMcp,
    /// Working-directory management (`SetWorkspace` and the workspace field).
    WorkspaceManagement,
    /// Appending to a File instead of replacing its bytes.
    AppendFile,
    /// Receiving a remote update from the Space.
    RemoteUpdate,
    /// Rendering, converting, and recalculating documents.
    DocumentEngine,
    /// Changing a Local Computer's background-process limit live.
    BackgroundProcessLimit,
}

impl ComputerFeature {
    /// The oldest channel version that carries this feature.
    #[must_use]
    pub const fn min_channel_version(self) -> u32 {
        match self {
            Self::ComputerMcp => COMPUTER_MCP_CHANNEL_VERSION,
            Self::WorkspaceManagement => WORKSPACE_MANAGEMENT_CHANNEL_VERSION,
            Self::AppendFile => APPEND_FILE_CHANNEL_VERSION,
            Self::RemoteUpdate => REMOTE_UPDATE_CHANNEL_VERSION,
            Self::DocumentEngine => DOCUMENT_ENGINE_CHANNEL_VERSION,
            // Capability-only: no channel version carries it, so only an
            // explicit advertisement grants it.
            Self::BackgroundProcessLimit => u32::MAX,
        }
    }

    /// The channel capability name corresponding to this feature.
    #[must_use]
    pub const fn capability(self) -> &'static str {
        match self {
            Self::ComputerMcp => COMPUTER_MCP_CAPABILITY,
            Self::WorkspaceManagement => WORKSPACE_MANAGEMENT_CAPABILITY,
            Self::AppendFile => APPEND_FILE_CAPABILITY,
            Self::RemoteUpdate => REMOTE_UPDATE_CAPABILITY,
            Self::DocumentEngine => DOCUMENT_ENGINE_CAPABILITY,
            Self::BackgroundProcessLimit => MAX_BACKGROUND_PROCESSES_CAPABILITY,
        }
    }

    /// The human-readable feature name used in refusals and notices.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ComputerMcp => "Computer MCP",
            Self::WorkspaceManagement => "working-directory changes",
            Self::AppendFile => "appending files",
            Self::RemoteUpdate => "remote updates",
            Self::DocumentEngine => "document tools",
            Self::BackgroundProcessLimit => "background process limit changes",
        }
    }
}

/// Recognized optional capabilities negotiated for one Computer channel.
///
/// On the wire, `Hello` and `Welcome` carry open `Vec<String>` lists so either
/// side ignores capability names introduced by a newer build without failing
/// to decode. Storing only recognized static names here keeps memory bounded
/// while uniting legacy version-implied features and capability-only features
/// behind one check. A Hosted Worker's user-space tool facts share the same
/// list as `has_*` names; they are readable through [`Self::supports`] but are
/// not advertised features or missing-feature requirements.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelCapabilities {
    supported: std::collections::BTreeSet<&'static str>,
}

impl ChannelCapabilities {
    /// Resolves the effective capabilities for a peer from its negotiated
    /// channel version and any explicit capability names it advertised.
    #[must_use]
    pub fn from_negotiated(negotiated_version: u32, declared: &[String]) -> Self {
        let mut supported = std::collections::BTreeSet::new();
        for (name, min_version) in KNOWN_CHANNEL_CAPABILITIES {
            if min_version.is_some_and(|floor| negotiated_version >= floor) {
                supported.insert(name);
            }
        }
        for name in declared {
            if let Some((known, _)) = KNOWN_CHANNEL_CAPABILITIES
                .iter()
                .find(|(known, _)| *known == name.as_str())
            {
                supported.insert(*known);
            }
            if let Some(fact) = REPORTED_FACT_CAPABILITIES
                .iter()
                .find(|fact| **fact == name.as_str())
            {
                supported.insert(*fact);
            }
        }
        Self { supported }
    }

    /// Returns whether this channel supports `capability`.
    #[must_use]
    pub fn supports(&self, capability: &str) -> bool {
        self.supported.contains(capability)
    }

    /// Returns whether this channel lacks any recognized capability of this
    /// build, including capabilities not exposed in [`ComputerFeature`].
    #[must_use]
    pub fn has_missing_known(&self) -> bool {
        KNOWN_CHANNEL_CAPABILITIES
            .iter()
            .any(|(name, _)| !self.supports(name))
    }

    /// Returns every user-visible feature this channel lacks, in a stable
    /// order.
    #[must_use]
    pub fn missing_features(&self) -> Vec<ComputerFeature> {
        [
            ComputerFeature::ComputerMcp,
            ComputerFeature::WorkspaceManagement,
            ComputerFeature::AppendFile,
            ComputerFeature::RemoteUpdate,
            ComputerFeature::DocumentEngine,
        ]
        .into_iter()
        .filter(|feature| !self.supports(feature.capability()))
        .collect()
    }

    /// Returns the capability names this Computer build advertises in `Hello`.
    #[must_use]
    pub fn advertised() -> Vec<String> {
        KNOWN_CHANNEL_CAPABILITIES
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .collect()
    }

    /// Returns the capability names this Space build advertises in `Welcome`.
    #[must_use]
    pub fn space_advertised() -> Vec<String> {
        Self::advertised()
    }
}

/// Returns every capability a Computer speaking `version` lacks.
///
/// The order is stable, so views and summaries stay deterministic.
#[must_use]
pub fn missing_features_for_version(version: u32) -> Vec<ComputerFeature> {
    ChannelCapabilities::from_negotiated(version, &[]).missing_features()
}

/// Compares two Neha application version strings (`MAJOR.MINOR.PATCH[-PRE][+BUILD]`).
///
/// Returns `None` when either string does not parse as a three-part numeric
/// release version, so callers never guess ordering from unparseable values.
#[must_use]
pub fn compare_app_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    let left = ParsedAppVersion::parse(left)?;
    let right = ParsedAppVersion::parse(right)?;
    Some(left.cmp(&right))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedAppVersion<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<&'a str>,
}

impl<'a> ParsedAppVersion<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_build = trimmed.split('+').next()?;
        let (core, prerelease) = match without_build.split_once('-') {
            Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
            Some(_) => return None,
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next()?)?;
        let minor = parse_numeric_part(parts.next()?)?;
        let patch = parse_numeric_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

impl Ord for ParsedAppVersion<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.prerelease, other.prerelease) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(left), Some(right)) => compare_prerelease(left, right),
            })
    }
}

impl PartialOrd for ParsedAppVersion<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(a), Some(b)) => {
                let ord = match (parse_numeric_part(a), parse_numeric_part(b)) {
                    (Some(an), Some(bn)) => an.cmp(&bn),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.cmp(b),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// How a connected Local Computer's build compares with a Space's build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputerBuildRelation {
    /// The Computer is older than the Space or lacks features the Space uses.
    Behind,
    /// The Computer matches the Space's channel and version.
    Current,
    /// The Computer shares the channel and version but carries a different build id.
    DifferentBuild,
    /// The Computer runs a newer channel or application version than the Space.
    Newer,
}

impl ComputerBuildRelation {
    /// Whether this relation means the Space has an update for the Computer.
    #[must_use]
    pub const fn needs_update(self) -> bool {
        matches!(self, Self::Behind | Self::DifferentBuild)
    }
}

/// Classifies a connected Computer's build relative to a Space's target build.
///
/// Comparing channel versions first handles pre-release builds that share an
/// application version number while advancing the channel; application version
/// ordering then distinguishes newer builds on the same channel so a Space
/// never flags a newer Local Computer as needing an update.
#[must_use]
pub fn classify_computer_build(
    computer_channel: u32,
    computer_app_version: Option<&str>,
    computer_build_id: Option<&str>,
    space_channel: u32,
    space_app_version: &str,
    space_build_id: Option<&str>,
    has_missing_features: bool,
) -> ComputerBuildRelation {
    if computer_channel > space_channel {
        return ComputerBuildRelation::Newer;
    }
    if computer_channel < space_channel || has_missing_features {
        return ComputerBuildRelation::Behind;
    }
    if let Some(computer_version) = computer_app_version {
        if let Some(ordering) = compare_app_versions(computer_version, space_app_version) {
            match ordering {
                std::cmp::Ordering::Greater => return ComputerBuildRelation::Newer,
                std::cmp::Ordering::Less => return ComputerBuildRelation::Behind,
                std::cmp::Ordering::Equal => {}
            }
        } else if computer_version != space_app_version {
            return ComputerBuildRelation::DifferentBuild;
        }
    }
    if computer_build_id.is_some()
        && space_build_id.is_some()
        && computer_build_id != space_build_id
    {
        ComputerBuildRelation::DifferentBuild
    } else {
        ComputerBuildRelation::Current
    }
}

/// Returns whether applying a target release would downgrade this Computer.
///
/// Uses the same `(channel, app_version)` ordering as
/// [`classify_computer_build`]: a strictly lower channel is a downgrade, a
/// strictly higher channel is an upgrade, and on the same channel (or when the
/// target channel is unknown) a strictly older application version is a
/// downgrade. Same-version builds on the same channel remain eligible so
/// repaired builds can replace one another.
#[must_use]
pub fn target_is_downgrade(
    target_channel: Option<u32>,
    target_app_version: &str,
    current_channel: u32,
    current_app_version: &str,
) -> bool {
    if let Some(channel) = target_channel {
        match channel.cmp(&current_channel) {
            std::cmp::Ordering::Less => return true,
            std::cmp::Ordering::Greater => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    compare_app_versions(target_app_version, current_app_version) == Some(std::cmp::Ordering::Less)
}

/// One Local Computer whose update state needs the owner's attention.
///
/// This rides beside waiting items rather than inside the Attention item
/// type, because a Computer update has no Run, Chat, or Bot identity to
/// answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerUpdateNotice {
    /// The Computer that needs attention.
    pub computer_id: crate::id::Id,
    /// Its name for its owner.
    pub name: String,
    /// Whether it needs an update before working or merely has one available.
    pub status: ComputerUpdateStatus,
    /// The version the Space wants this Computer to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub target_version: Option<String>,
    /// The Space build id the target names, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub target_build_id: Option<String>,
    /// Capabilities this Computer's version lacks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_capabilities: Vec<ComputerFeature>,
    /// How this Computer can update itself, when the Space knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub update_capability: Option<ComputerUpdateCapability>,
}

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
/// Why Local application control is refused when the acting User is not the
/// Computer's owner or no ready app driver is attached.
pub const LOCAL_APP_CONTROL_REFUSAL: &str =
    "Local app control requires the Computer owner and a ready driver";

/// Why an application action is refused after the User allowed it: the
/// operating system still does not grant the driver its permission.
///
/// The approval card asks the User to grant it; this sentence is the safety
/// net for a call that reaches dispatch before the grant lands.
pub const APP_PERMISSION_REFUSAL: &str = "the system permission for app control is not granted yet; open the Computer's permission settings, then try again";

/// Whether a Computer's channel is a Windows desktop, including an older
/// daemon that declares only the Windows path style and omits `os`.
#[must_use]
pub fn is_windows_platform(
    platform_os: Option<&str>,
    path_style: crate::folder::PathStyle,
) -> bool {
    platform_os == Some("windows")
        || (platform_os.is_none() && path_style == crate::folder::PathStyle::Windows)
}

/// Why a Windows Local Computer cannot view or operate desktop apps right now:
/// there is no active, unlocked interactive desktop session.
///
/// The Preflight planner, the Replan fallback, and Dispatch share this exact
/// sentence so the Model sees one truthful explanation: shell and file work
/// still runs, and the User is never sent to permission settings or remote
/// desktop tools for a locked Windows desktop.
#[must_use]
pub fn windows_desktop_locked_refusal(computer_name: &str) -> String {
    format!(
        "{computer_name} is currently locked (no active interactive Windows desktop session), so desktop apps cannot be viewed or operated right now. Commands and files on {computer_name} still work. Do not ask the user to open permission settings or change the execution policy, do not send a settings action card, and do not suggest remote desktop tools. If the task can be done via shell or files, do it directly; if it is a public web page and a Hosted Computer browser is available, offer to use that instead; otherwise briefly ask the user to unlock and sign in to {computer_name} and tell you when ready."
    )
}

/// The user-facing refusal when a Hosted Worker cannot start because the
/// platform's active Worker queue is full or the wait for a slot ran out.
///
/// The UI matches this exact sentence to word the refusal and offer a retry,
/// so the Space, push notifications, and the Automation reducer all read
/// it from here instead of copying the wording.
pub const HOSTED_COMPUTER_BUSY_REFUSAL: &str =
    "the Hosted Computer is busy and could not start right now";

/// Returns why an offline Local Computer cannot run an action right now.
#[must_use]
pub fn local_offline_refusal(name: &str) -> String {
    format!("{name} is offline, so nothing can run there now")
}

/// Returns why a Local Computer cannot run an action, naming an update when
/// its status explains the absence better than a plain disconnect.
#[must_use]
pub fn local_unavailable_refusal(name: &str, status: Option<ComputerUpdateStatus>) -> String {
    match status {
        Some(ComputerUpdateStatus::UpdateRequired) => format!(
            "{name} needs an update before it can be used again; update Neha on that computer, then reconnect it"
        ),
        Some(ComputerUpdateStatus::SpaceOutdated) => format!(
            "{name} runs a newer Neha version than this Space; update this Space, then reconnect that computer"
        ),
        _ => local_offline_refusal(name),
    }
}

/// Returns why an online Computer cannot use one feature it is too old for.
#[must_use]
pub fn feature_unavailable_refusal(name: &str, feature: ComputerFeature) -> String {
    format!(
        "{name} is online, but its Neha version does not support {} yet; update Neha on that computer, then try again",
        feature.label()
    )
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

/// One bounded window preview for the Space's in-memory window strip.
///
/// This travels beside the Model's [`WirePicture`], never inside it: previews
/// are not model input and are not persisted. The title is absent when the
/// native window has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPreview {
    /// The native window identifier, stable across previews of that window.
    pub window_id: String,
    /// The application's human-readable name.
    pub app_name: String,
    /// The window title, when the native window reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    /// The small JPEG preview, within the preview byte and edge budgets.
    pub picture: WirePicture,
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

    /// Returns the complete stream bytes when nothing has been evicted past
    /// `HEAD_BYTES + TAIL_BYTES`, or `None` once truncation began.
    #[must_use]
    pub fn retained_full(&self) -> Option<Vec<u8>> {
        (self.total <= (HEAD_BYTES + TAIL_BYTES) as u64).then(|| self.full())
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
            usage: Box::new(Usage::default()),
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
        usage: Box::new(Usage::default()),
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

#[cfg(test)]
mod tests {
    use super::{
        ActionResult, ActionStatus, AppAction, AppControlDriver, AppMouseButton,
        BINARY_SNIFF_BYTES, BrowserAction, ComputerMcpServerConfig, ComputerMcpServerConfigInput,
        DEFAULT_TIMEOUT, FileContent, HEAD_BYTES, MAX_READ_BYTES, Picture, PictureFormat,
        ScreenCommand, SecretText, ShellExit, ShellOutcome, ShellOutput, ShellStream, TAIL_BYTES,
        ToolOutput, render_file, render_shell, truncate,
    };
    use zeroize::{Zeroize, ZeroizeOnDrop};

    #[test]
    fn a_result_without_usage_reads_as_zero_and_round_trips_its_usage() {
        // A daemon or record written before the transient field existed omits
        // `usage`; it must read as zero instead of failing.
        let old: ActionResult = serde_json::from_value(serde_json::json!({
            "status": "succeeded",
            "output": {"text": "ok", "truncated": false, "omitted_bytes": 0},
            "error": null,
        }))
        .expect("an older ActionResult still reads");
        assert_eq!(*old.usage, crate::usage::Usage::default());

        let used =
            ActionResult::succeeded(ToolOutput::full("ok")).with_usage(crate::usage::Usage {
                web_search_requests: 2,
                ..crate::usage::Usage::default()
            });
        let value = serde_json::to_value(&used).expect("serialize");
        assert_eq!(value["usage"]["web_search_requests"], 2);
        let round: ActionResult = serde_json::from_value(value).expect("deserialize");
        assert_eq!(*round.usage, *used.usage);
    }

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
            preview: true,
            max_elements: Some(100),
            authorized_app_id: Some("com.apple.notes".to_owned()),
        };
        let encoded = serde_json::to_value(&observe).unwrap();
        assert_eq!(encoded["kind"], "app_observe");
        assert_eq!(encoded["authorized_app_id"], "com.apple.notes");
        assert_eq!(encoded["preview"], true);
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
            authorized_app_id: Some("com.apple.notes".to_owned()),
            allow_foreground: true,
            preview: true,
        };
        assert!(act.is_app() && act.is_input());
        let act_encoded = serde_json::to_value(&act).unwrap();
        assert_eq!(act_encoded["authorized_app_id"], "com.apple.notes");
        assert_eq!(act_encoded["allow_foreground"], true);
        assert_eq!(act_encoded["preview"], true);
        assert_eq!(
            serde_json::from_value::<ScreenCommand>(act_encoded).unwrap(),
            act
        );
        let wait = ScreenCommand::AppAct {
            app: None,
            window: None,
            action: AppAction::Wait { ms: 10 },
            authorized_app_id: None,
            allow_foreground: false,
            preview: false,
        };
        assert!(wait.is_app() && !wait.is_input());
        let elapsed = ScreenCommand::AppAct {
            app: None,
            window: None,
            action: AppAction::Show,
            authorized_app_id: None,
            allow_foreground: false,
            preview: false,
        };
        assert!(elapsed.is_input());

        // Secret text is never rendered in Debug.
        let secret = ScreenCommand::AppTypeSecret {
            target: "@s:e1".to_owned(),
            text: "hunter2".into(),
            authorized_app_id: Some("com.apple.notes".to_owned()),
        };
        let debug = format!("{secret:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("[redacted]"), "{debug}");
        assert!(debug.contains("authorized_app_id"), "{debug}");
    }

    #[test]
    fn older_application_commands_decode_without_authorization_fields_and_new_ones_round_trip() {
        // A v31 Space omits both new fields; the daemon must decode the old
        // payloads as the previous behavior (no re-check, no foreground gate).
        let observe: ScreenCommand = serde_json::from_str(
            r#"{"kind":"app_observe","app":"app-1","window":"w1","query":null,"show_diff":false,"include_menus":false,"screenshot":false,"max_elements":null}"#,
        )
        .unwrap();
        match observe {
            ScreenCommand::AppObserve {
                authorized_app_id,
                preview,
                ..
            } => {
                assert_eq!(authorized_app_id, None);
                assert!(!preview);
            }
            other => panic!("expected app_observe, got {other:?}"),
        }
        let act: ScreenCommand = serde_json::from_str(
            r#"{"kind":"app_act","app":null,"window":"w1","action":{"kind":"click","target":"@obs-1:e2"}}"#,
        )
        .unwrap();
        match act {
            ScreenCommand::AppAct {
                authorized_app_id,
                allow_foreground,
                preview,
                ..
            } => {
                assert_eq!(authorized_app_id, None);
                assert!(!allow_foreground);
                assert!(!preview);
            }
            other => panic!("expected app_act, got {other:?}"),
        }
        let secret: ScreenCommand = serde_json::from_str(
            r#"{"kind":"app_type_secret","target":"@obs-1:e2","text":"secret"}"#,
        )
        .unwrap();
        match secret {
            ScreenCommand::AppTypeSecret {
                authorized_app_id, ..
            } => assert_eq!(authorized_app_id, None),
            other => panic!("expected app_type_secret, got {other:?}"),
        }
        // An old daemon receives the v31 spelling unchanged when the new
        // fields stay at their defaults.
        let old_observe = ScreenCommand::AppObserve {
            app: Some("app-1".to_owned()),
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            preview: false,
            max_elements: None,
            authorized_app_id: None,
        };
        let encoded = serde_json::to_value(&old_observe).unwrap();
        assert!(encoded.get("authorized_app_id").is_none(), "{encoded}");
        assert!(encoded.get("preview").is_none(), "{encoded}");
        let old_act = ScreenCommand::AppAct {
            app: None,
            window: None,
            action: AppAction::Wait { ms: 1 },
            authorized_app_id: None,
            allow_foreground: false,
            preview: false,
        };
        let encoded = serde_json::to_value(&old_act).unwrap();
        assert!(encoded.get("authorized_app_id").is_none(), "{encoded}");
        assert!(encoded.get("allow_foreground").is_none(), "{encoded}");
        assert!(encoded.get("preview").is_none(), "{encoded}");
    }

    #[test]
    fn a_window_preview_round_trips_and_an_absent_title_defaults_to_none() {
        use super::WindowPreview;
        let preview = WindowPreview {
            window_id: "w1".to_owned(),
            app_name: "Notes".to_owned(),
            window_title: Some("Doc".to_owned()),
            picture: super::WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: "AAEC/w".to_owned(),
                width: 640,
                height: 400,
                display_width: 1280,
                display_height: 800,
            },
        };
        let encoded = serde_json::to_value(&preview).unwrap();
        assert_eq!(encoded["window_title"], "Doc");
        assert_eq!(
            serde_json::from_value::<WindowPreview>(encoded).unwrap(),
            preview
        );

        let old = serde_json::json!({
            "window_id": "w1",
            "app_name": "Notes",
            "picture": {
                "media_type": "image/jpeg",
                "bytes": "AAEC/w",
                "width": 640,
                "height": 400,
                "display_width": 1280,
                "display_height": 800,
            },
        });
        let decoded: WindowPreview = serde_json::from_value(old).unwrap();
        assert_eq!(decoded.window_title, None);
        assert!(
            serde_json::to_value(decoded)
                .unwrap()
                .get("window_title")
                .is_none()
        );
    }

    #[test]
    fn canonical_app_ids_prefer_bundle_then_executable_then_name() {
        use super::{canonical_app_id, canonical_app_id_for};
        assert_eq!(
            canonical_app_id_for(
                Some("com.apple.Notes"),
                Some("/Applications/Notes"),
                "Notes"
            ),
            "com.apple.notes"
        );
        assert_eq!(
            canonical_app_id_for(
                None,
                Some("/Applications/Notes.app/Contents/MacOS/Notes"),
                "Notes"
            ),
            "notes"
        );
        assert_eq!(
            canonical_app_id_for(
                None,
                Some(r"C:\Program Files\1Password\1Password.exe"),
                "1Password"
            ),
            "1password.exe"
        );
        assert_eq!(
            canonical_app_id_for(None, Some("  "), "  Visual   Studio  "),
            "name:visual-studio"
        );
        assert_eq!(canonical_app_id_for(None, None, "   "), "name:unknown");
        // The PR 1 helper keeps its exact behavior and delegates.
        assert_eq!(
            canonical_app_id(Some("COM.Apple.Notes"), "Notes"),
            "com.apple.notes"
        );
        assert_eq!(canonical_app_id(None, "Notes"), "name:notes");
        assert_eq!(canonical_app_id(None, ""), "name:unknown");
    }

    #[test]
    fn protected_credential_apps_cover_bundles_executables_and_names() {
        use super::protected_credential_app;
        for (bundle, executable, name) in [
            (Some("com.apple.keychainaccess"), None, "Keychain Access"),
            (Some("com.apple.passwords"), None, "Passwords"),
            (Some("com.1password.1password"), None, "1Password"),
            (Some("com.agilebits.onepassword7"), None, "Something"),
            (Some("com.apple.securityagent"), None, "Something"),
            (Some("ch.protonpass.desktop"), None, "Something"),
            (Some("com.nordpass.macos.NordPass"), None, "Something"),
            (
                Some("com.keepersecurity.passwordmanager"),
                None,
                "Something",
            ),
            (Some("in.sinew.Enpass-Desktop"), None, "Something"),
            (Some("com.bitwarden.desktop"), None, "Bitwarden"),
            (Some("org.keepassxc.keepassxc"), None, "KeePassXC"),
            (Some("com.dashlane.dashlane"), None, "Dashlane"),
            (Some("com.lastpass.lastpass"), None, "LastPass"),
            (
                None,
                Some(r"C:\Windows\System32\CredentialUIBroker.exe"),
                "Windows Security",
            ),
            (None, Some("/usr/bin/seahorse"), "Passwords and Keys"),
            (None, Some("/usr/bin/kwalletmanager5"), "KWalletManager"),
            (
                None,
                Some(r"C:\Program Files\1Password\1Password.exe"),
                "Something",
            ),
            (None, Some("bitwarden.exe"), "Something"),
            (None, Some("/usr/bin/keepassxc"), "Something"),
            (None, Some("keepass.exe"), "Something"),
            (None, Some("credwiz.exe"), "Something"),
            (None, Some("dashlane.exe"), "Something"),
            (None, Some("lastpass.exe"), "Something"),
            (None, None, "Keychain Access"),
            (None, None, "Passwords"),
            (None, None, "1Password"),
            (None, None, "Bitwarden"),
            (None, None, "KeePassXC"),
            (None, None, "KeePass"),
            (None, None, "Dashlane"),
            (None, None, "LastPass"),
            (None, None, "Credential Manager"),
            (None, None, "钥匙串访问"),
            (None, None, "密码"),
            (None, None, "凭据管理器"),
        ] {
            let reason = protected_credential_app(bundle, executable, name);
            assert_eq!(
                reason,
                Some(super::PROTECTED_APP_REFUSAL),
                "{bundle:?} {executable:?} {name}"
            );
        }
        for (bundle, executable, name) in [
            (
                Some("com.apple.Notes"),
                Some("/Applications/Notes"),
                "Notes",
            ),
            (Some("com.tinyspeck.slackmacgap"), None, "Slack"),
            (None, Some("/usr/bin/keepassxc-cli"), "Terminal"),
            (None, None, "1Password Companion"),
        ] {
            assert_eq!(
                protected_credential_app(bundle, executable, name),
                None,
                "{bundle:?} {executable:?} {name}"
            );
        }
    }

    #[test]
    fn app_control_driver_wire_values() {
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
            bytes: Vec::new().into(),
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
            usage: Box::new(crate::usage::Usage::default()),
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
                allow_http: false,
                expected_origin: None,
            },
        };
        let debug = format!("{command:?}");
        assert!(!debug.contains("correct-horse"), "{debug}");
        let wire = serde_json::to_value(&command).expect("serializes");
        assert_eq!(wire["action"]["text"], "correct-horse");
        assert!(
            wire["action"].get("allow_http").is_none()
                && wire["action"].get("expected_origin").is_none(),
            "an HTTPS fill stays wire-identical to N-1 daemons: {wire}"
        );
        assert!(
            serde_json::from_value::<ScreenCommand>(wire)
                .expect("decodes")
                .is_input()
        );

        // An N-1 daemon ignores the later fields; a legacy frame decodes
        // fail-closed with `allow_http = false`.
        let legacy: ScreenCommand = serde_json::from_value(serde_json::json!({
            "kind": "browser_act",
            "action": {"kind": "fill_secret", "target": "@e2", "text": "correct-horse"}
        }))
        .expect("legacy frame decodes");
        let ScreenCommand::BrowserAct {
            action:
                BrowserAction::FillSecret {
                    allow_http,
                    expected_origin,
                    ..
                },
        } = legacy
        else {
            panic!("the legacy frame stayed a browser secret fill");
        };
        assert!(!allow_http);
        assert_eq!(expected_origin, None);
        let unknown: ScreenCommand = serde_json::from_value(serde_json::json!({
            "kind": "browser_act",
            "action": {
                "kind": "fill_secret",
                "target": "@e2",
                "text": "correct-horse",
                "future_field": true
            }
        }))
        .expect("unknown fields stay ignored across versions");
        let ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret { allow_http, .. },
        } = unknown
        else {
            panic!("the future frame stayed a browser secret fill");
        };
        assert!(!allow_http);

        let approved = BrowserAction::FillSecret {
            target: "@e2".to_owned(),
            text: secret.clone(),
            allow_http: true,
            expected_origin: Some("http://example.com".to_owned()),
        };
        let wire = serde_json::to_value(&approved).expect("serializes");
        assert_eq!(wire["allow_http"], true);
        assert_eq!(wire["expected_origin"], "http://example.com");
        let decoded: BrowserAction = serde_json::from_value(wire).expect("decodes");
        assert_eq!(decoded, approved);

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

    #[test]
    fn the_compatibility_window_reports_only_the_features_a_version_lacks() {
        assert_eq!(
            super::missing_features_for_version(super::CHANNEL_VERSION),
            Vec::new()
        );
        assert_eq!(
            super::missing_features_for_version(28),
            vec![
                super::ComputerFeature::RemoteUpdate,
                super::ComputerFeature::DocumentEngine,
            ],
            "a v28 Computer keeps every working feature and only lacks remote updates and document tools"
        );
        assert_eq!(
            super::missing_features_for_version(29),
            vec![super::ComputerFeature::DocumentEngine],
            "a v29 Computer has remote updates and only lacks document tools"
        );
        assert_eq!(
            super::missing_features_for_version(27),
            vec![
                super::ComputerFeature::RemoteUpdate,
                super::ComputerFeature::DocumentEngine,
            ],
            "a v27 Computer keeps every working feature and only lacks remote updates and document tools"
        );
        assert_eq!(
            super::missing_features_for_version(22),
            vec![
                super::ComputerFeature::ComputerMcp,
                super::ComputerFeature::WorkspaceManagement,
                super::ComputerFeature::AppendFile,
                super::ComputerFeature::RemoteUpdate,
                super::ComputerFeature::DocumentEngine,
            ]
        );
        assert_eq!(super::MIN_CHANNEL_VERSION, 27);
        assert_eq!(super::CHANNEL_VERSION, 32);
        assert_eq!(super::MAINTENANCE_PROTOCOL_MIN_VERSION, 29);
        assert_eq!(super::REMOTE_UPDATE_CHANNEL_VERSION, 29);
        assert_eq!(super::DOCUMENT_ENGINE_CHANNEL_VERSION, 30);
        assert_eq!(super::CODING_CONVERSATION_CHANNEL_VERSION, 31);
        assert_eq!(super::APP_AUTH_CHANNEL_VERSION, 32);
        const {
            assert!(
                super::MAINTENANCE_PROTOCOL_MIN_VERSION >= super::REMOTE_UPDATE_CHANNEL_VERSION,
                "a maintenance channel must speak the update frames it exists to carry"
            );
        }
    }

    /// The update progress wire shapes are permanent: a Space and a Computer
    /// on any version in the window must keep reading them, and the generated
    /// TypeScript mirrors them.
    #[test]
    fn update_stage_and_progress_keep_their_pinned_wire_shapes() {
        let stages = [
            ("queued", super::UpdateStage::Queued),
            ("waiting_for_idle", super::UpdateStage::WaitingForIdle),
            ("downloading", super::UpdateStage::Downloading),
            ("verifying", super::UpdateStage::Verifying),
            ("installing", super::UpdateStage::Installing),
            ("restarting", super::UpdateStage::Restarting),
            ("succeeded", super::UpdateStage::Succeeded),
            ("rolled_back", super::UpdateStage::RolledBack),
            ("failed", super::UpdateStage::Failed),
        ];
        for (spelling, stage) in stages {
            assert_eq!(
                serde_json::to_value(stage).unwrap(),
                serde_json::json!(spelling)
            );
            assert_eq!(
                serde_json::from_value::<super::UpdateStage>(serde_json::json!(spelling)).unwrap(),
                stage
            );
            assert_eq!(
                stage.is_terminal(),
                matches!(
                    stage,
                    super::UpdateStage::Succeeded
                        | super::UpdateStage::RolledBack
                        | super::UpdateStage::Failed
                ),
                "{spelling}"
            );
        }
        let bare = super::ComputerUpdateProgress {
            stage: super::UpdateStage::Downloading,
            progress_pct: None,
            message: None,
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            serde_json::json!({ "stage": "downloading" })
        );
        assert_eq!(
            serde_json::from_value::<super::ComputerUpdateProgress>(
                serde_json::json!({ "stage": "failed" })
            )
            .unwrap(),
            super::ComputerUpdateProgress {
                stage: super::UpdateStage::Failed,
                progress_pct: None,
                message: None,
            },
            "the optional fields default when an older reader omitted them"
        );
        let full = super::ComputerUpdateProgress {
            stage: super::UpdateStage::Failed,
            progress_pct: Some(100),
            message: Some("the artifact digest does not match".to_owned()),
        };
        assert_eq!(
            serde_json::to_value(&full).unwrap(),
            serde_json::json!({
                "stage": "failed",
                "progress_pct": 100,
                "message": "the artifact digest does not match",
            })
        );
        assert!(
            serde_json::from_value::<super::ComputerUpdateProgress>(
                serde_json::json!({ "stage": "teleporting" })
            )
            .is_err()
        );
    }

    #[test]
    fn an_unavailable_local_computer_explains_an_update_instead_of_offline() {
        assert_eq!(
            super::local_unavailable_refusal("Desk Mac", None),
            super::local_offline_refusal("Desk Mac")
        );
        assert_eq!(
            super::local_unavailable_refusal(
                "Desk Mac",
                Some(super::ComputerUpdateStatus::UpToDate)
            ),
            super::local_offline_refusal("Desk Mac")
        );
        let required = super::local_unavailable_refusal(
            "Desk Mac",
            Some(super::ComputerUpdateStatus::UpdateRequired),
        );
        assert!(required.contains("needs an update"), "{required}");
        assert!(!required.contains("offline"), "{required}");
        let outdated = super::local_unavailable_refusal(
            "Desk Mac",
            Some(super::ComputerUpdateStatus::SpaceOutdated),
        );
        assert!(
            outdated.contains("newer Neha version than this Space"),
            "{outdated}"
        );
        assert!(!outdated.contains("offline"), "{outdated}");
    }

    #[test]
    fn a_missing_feature_refusal_names_the_feature_and_the_online_machine() {
        let refusal =
            super::feature_unavailable_refusal("Desk Mac", super::ComputerFeature::ComputerMcp);
        assert!(refusal.contains("Desk Mac"), "{refusal}");
        assert!(refusal.contains("online"), "{refusal}");
        assert!(refusal.contains("Computer MCP"), "{refusal}");
        assert!(refusal.contains("update Neha"), "{refusal}");
    }

    #[test]
    fn update_capability_serializes_as_a_tagged_union() {
        let one_click = serde_json::to_value(super::ComputerUpdateCapability::OneClick).unwrap();
        assert_eq!(one_click, serde_json::json!({"kind": "one_click"}));
        let manual = serde_json::to_value(super::ComputerUpdateCapability::ManualOnly {
            reason: super::UpdateUnavailableReason::LegacyDaemon,
        })
        .unwrap();
        assert_eq!(
            manual,
            serde_json::json!({"kind": "manual_only", "reason": "legacy_daemon"})
        );
    }

    #[test]
    fn channel_capabilities_combine_legacy_versions_and_explicit_names_while_ignoring_unknowns() {
        let v28 = super::ChannelCapabilities::from_negotiated(28, &[]);
        assert!(v28.supports(super::COMPUTER_MCP_CAPABILITY));
        assert!(v28.supports(super::WORKSPACE_MANAGEMENT_CAPABILITY));
        assert!(v28.supports(super::APPEND_FILE_CAPABILITY));
        assert!(!v28.supports(super::REMOTE_UPDATE_CAPABILITY));
        assert!(!v28.supports(super::DOCUMENT_ENGINE_CAPABILITY));
        assert!(!v28.supports(super::CODING_CONVERSATION_CAPABILITY));
        assert!(!v28.supports(super::CODING_TRANSCRIPT_CAPABILITY));
        assert!(!v28.supports(super::FILE_EDIT_WINDOW_CAPABILITY));
        assert!(!v28.supports(super::APP_AUTH_CAPABILITY));
        assert_eq!(
            v28.missing_features(),
            vec![
                super::ComputerFeature::RemoteUpdate,
                super::ComputerFeature::DocumentEngine,
            ]
        );

        let v31 = super::ChannelCapabilities::from_negotiated(31, &[]);
        assert!(
            !v31.supports(super::APP_AUTH_CAPABILITY),
            "app_auth requires channel 32 or an explicit capability advertisement"
        );

        let v31_legacy = super::ChannelCapabilities::from_negotiated(super::CHANNEL_VERSION, &[]);
        assert!(
            !v31_legacy.supports(super::FILE_EDIT_WINDOW_CAPABILITY),
            "file_edit_window requires explicit capability advertisement"
        );
        assert!(v31_legacy.supports(super::APP_AUTH_CAPABILITY));
        assert!(v31_legacy.has_missing_known());

        let with_future = super::ChannelCapabilities::from_negotiated(
            super::CHANNEL_VERSION,
            &[
                super::CODING_CONVERSATION_CAPABILITY.to_owned(),
                super::CODING_TRANSCRIPT_CAPABILITY.to_owned(),
                super::FILE_EDIT_WINDOW_CAPABILITY.to_owned(),
                super::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned(),
                "future_experimental_capability".to_owned(),
            ],
        );
        assert!(with_future.supports(super::CODING_CONVERSATION_CAPABILITY));
        assert!(with_future.supports(super::CODING_TRANSCRIPT_CAPABILITY));
        assert!(with_future.supports(super::FILE_EDIT_WINDOW_CAPABILITY));
        assert!(with_future.supports(super::MAX_BACKGROUND_PROCESSES_CAPABILITY));
        assert!(!with_future.supports("future_experimental_capability"));
        assert!(with_future.missing_features().is_empty());
        assert!(!with_future.has_missing_known());

        let advertised = super::ChannelCapabilities::advertised();
        assert!(advertised.contains(&super::CODING_CONVERSATION_CAPABILITY.to_owned()));
        assert!(advertised.contains(&super::CODING_TRANSCRIPT_CAPABILITY.to_owned()));
        assert!(advertised.contains(&super::FILE_EDIT_WINDOW_CAPABILITY.to_owned()));
        assert!(advertised.contains(&super::DOCUMENT_ENGINE_CAPABILITY.to_owned()));
        assert!(advertised.contains(&super::REMOTE_UPDATE_CAPABILITY.to_owned()));
        assert!(advertised.contains(&super::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()));
        assert!(advertised.contains(&super::APP_AUTH_CAPABILITY.to_owned()));
        assert_eq!(super::KNOWN_CHANNEL_CAPABILITIES.len(), 10);
    }

    #[test]
    fn worker_tool_capabilities_are_reported_facts_not_negotiated_features() {
        let declared: Vec<String> = [
            super::WORKER_HAS_SCREEN_CAPABILITY,
            super::WORKER_HAS_BROWSER_CAPABILITY,
            super::WORKER_HAS_LIBREOFFICE_CAPABILITY,
            super::WORKER_HAS_OFFICE_PYTHON_CAPABILITY,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let with_tools =
            super::ChannelCapabilities::from_negotiated(super::CHANNEL_VERSION, &declared);
        assert!(declared.iter().all(|name| with_tools.supports(name)));
        let plain = super::ChannelCapabilities::from_negotiated(super::CHANNEL_VERSION, &[]);
        assert!(declared.iter().all(|name| !plain.supports(name)));
        assert_eq!(with_tools.missing_features(), plain.missing_features());
        assert!(
            !super::ChannelCapabilities::advertised()
                .iter()
                .any(|advertised| declared.contains(advertised)),
            "a tool fact is not a Space/Computer feature advertisement"
        );
    }

    #[test]
    fn desktop_remote_install_is_a_reported_fact_not_a_negotiated_feature() {
        let mut declared = super::ChannelCapabilities::advertised();
        declared.push(super::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned());
        let with_desktop =
            super::ChannelCapabilities::from_negotiated(super::CHANNEL_VERSION, &declared);
        assert!(
            with_desktop.supports(super::DESKTOP_REMOTE_INSTALL_CAPABILITY),
            "the reported fact is retained for capability checks"
        );
        assert!(
            !with_desktop.has_missing_known(),
            "reporting the Desktop shell fact never makes a Computer look outdated"
        );
        let plain = super::ChannelCapabilities::from_negotiated(
            super::CHANNEL_VERSION,
            &super::ChannelCapabilities::advertised(),
        );
        assert!(!plain.supports(super::DESKTOP_REMOTE_INSTALL_CAPABILITY));
        assert!(
            !plain.has_missing_known(),
            "a CLI Local Computer must never look outdated for lacking this fact"
        );
        assert_eq!(with_desktop.missing_features(), plain.missing_features());
        assert!(
            !super::ChannelCapabilities::advertised()
                .iter()
                .any(|name| name == super::DESKTOP_REMOTE_INSTALL_CAPABILITY),
            "the Desktop shell fact is never advertised as a Space feature"
        );
        assert_eq!(super::KNOWN_CHANNEL_CAPABILITIES.len(), 10);
    }

    #[test]
    fn app_version_ordering_and_downgrade_classification_handle_releases_and_channels() {
        use std::cmp::Ordering;

        assert_eq!(
            super::compare_app_versions("2026.12.1", "2026.12.1"),
            Some(Ordering::Equal)
        );
        assert_eq!(
            super::compare_app_versions("2026.12.10", "2026.12.2"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            super::compare_app_versions("2026.12.1", "2026.12.1-beta.2"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            super::compare_app_versions("2026.12.1-beta.10", "2026.12.1-beta.2"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            super::compare_app_versions("2026.12.1+build1", "2026.12.1+build2"),
            Some(Ordering::Equal)
        );
        assert_eq!(super::compare_app_versions("dev", "2026.12.1"), None);

        // Same app_version, newer channel (e.g. ch 31 Computer vs ch 30 Space).
        assert_eq!(
            super::classify_computer_build(
                31,
                Some("2026.12.1"),
                Some("new"),
                30,
                "2026.12.1",
                Some("old"),
                false,
            ),
            super::ComputerBuildRelation::Newer
        );
        // Same channel, newer app_version.
        assert_eq!(
            super::classify_computer_build(
                31,
                Some("2027.1.1"),
                Some("new"),
                31,
                "2026.12.1",
                Some("old"),
                false,
            ),
            super::ComputerBuildRelation::Newer
        );
        // Same channel and app_version, different build id remains eligible.
        assert_eq!(
            super::classify_computer_build(
                31,
                Some("2026.12.1"),
                Some("a"),
                31,
                "2026.12.1",
                Some("b"),
                false,
            ),
            super::ComputerBuildRelation::DifferentBuild
        );
        // Missing capabilities mark the Computer behind even on the same version.
        assert_eq!(
            super::classify_computer_build(
                31,
                Some("2026.12.1"),
                None,
                31,
                "2026.12.1",
                None,
                true,
            ),
            super::ComputerBuildRelation::Behind
        );

        assert!(super::target_is_downgrade(
            Some(30),
            "2026.12.1",
            31,
            "2026.12.1"
        ));
        assert!(super::target_is_downgrade(
            Some(31),
            "2026.12.0",
            31,
            "2026.12.1"
        ));
        assert!(!super::target_is_downgrade(
            Some(31),
            "2026.12.1",
            31,
            "2026.12.1"
        ));
        assert!(!super::target_is_downgrade(
            Some(31),
            "2026.12.2",
            31,
            "2026.12.1"
        ));
        // Higher channel outranks app_version, matching classify_computer_build.
        assert!(!super::target_is_downgrade(
            Some(32),
            "2026.12.1",
            31,
            "2026.12.2"
        ));
    }

    #[test]
    fn user_active_error_matches_only_standalone_token() {
        assert!(super::is_user_active_error("USER_ACTIVE"));
        assert!(super::is_user_active_error(
            "USER_ACTIVE: the User is typing"
        ));
        assert!(super::is_user_active_error(
            "Completed 1/2 actions; action 2 (left_click) failed: USER_ACTIVE: hands on keyboard"
        ));
        assert!(!super::is_user_active_error(
            "NOT_USER_ACTIVE: unrelated error"
        ));
        assert!(!super::is_user_active_error(
            "USER_ACTIVE_OTHER: unrelated error"
        ));
        assert!(!super::is_user_active_error("ordinary failure"));
    }
}
