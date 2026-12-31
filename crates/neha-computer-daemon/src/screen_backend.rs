//! Screens a resident Computer can provide. A Hosted desktop is isolated per
//! Bot. A Local desktop belongs to the person at the machine.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(target_os = "linux")]
use zeroize::Zeroize;

use crate::screen_driver::{ScreenCommand, picture_when_ready};
use crate::{Desktops, Picture, ScreenDriver};
use neha_computer::channel::{ControlEvent, PlatformPermission};

#[cfg(target_os = "linux")]
use crate::ibus_input::IbusInput as Input;
#[cfg(target_os = "linux")]
use crate::screen_driver::text_keysym_of;
#[cfg(not(target_os = "linux"))]
type Input = ();

/// The longest a Bot's `wait` action may sleep.
///
/// The tool schema derives its maximum from this execution-side limit, and the
/// limit stays below the shell's default timeout so a remote answer can arrive
/// before the Space stops waiting for it.
pub use neha::computer::MAX_WAIT;

/// Why one viewer input event did not reach a desktop.
///
/// The backend decides the class where the knowledge lives: whether the event
/// itself has no expression on this screen, or whether the route it would
/// reach can no longer be verified. The daemon never guesses this from the
/// message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InjectError {
    /// This event cannot be expressed on the current screen. Only this event
    /// is refused; the control session and its route stay usable.
    Unsupported(String),
    /// The target or route can no longer be verified, or the event would reach
    /// Neha's own process tree. The caller ends control and releases what the
    /// session still holds down.
    Protected(String),
}

impl InjectError {
    /// Returns the human-readable reason.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Unsupported(reason) | Self::Protected(reason) => reason,
        }
    }

    /// Returns the owned human-readable reason.
    #[must_use]
    pub fn into_message(self) -> String {
        match self {
            Self::Unsupported(reason) | Self::Protected(reason) => reason,
        }
    }
}

impl fmt::Display for InjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for InjectError {}

/// What one cancellable injection did.
///
/// The daemon must not synthesize a release for a press that a cancelled
/// backend never sent: a release with no matching press is refused and would
/// remain pending forever. Backends report `Cancelled` only when nothing
/// reached the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectOutcome {
    /// The event (or at least the part already delivered of a text submission)
    /// reached the desktop.
    Applied,
    /// Cancellation stopped the event before anything reached the desktop.
    Cancelled,
}

/// A shared stop flag for one in-flight screen input injection.
///
/// The channel's reader cancels the flag as soon as control ends, so a long
/// text submission stops between batches (Hosted) or characters (Wayland)
/// instead of continuing to type after the screen was given back.
#[derive(Clone, Debug, Default)]
pub struct InjectCancel(Arc<AtomicBool>);

impl InjectCancel {
    /// Returns a flag that has not been cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the in-flight injection to stop as soon as it reaches a boundary.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The largest text one in-process IBus commit carries. A normal channel text
/// is one signal; only a larger Bot `Type` action is split to keep each
/// D-Bus request bounded.
#[cfg(target_os = "linux")]
const IBUS_CHUNK_CHARS: usize = 4096;

/// The one message a failed secret submission reveals.
///
/// It names neither the secret, its length, nor which chunk failed: a Vault
/// password is human-secret material and must not leak into a caller or Record.
const SECRET_INPUT_FAILURE: &str = "the input method did not commit the secret";

/// Redacts a secret submission failure to one generic message.
fn redact_secret_failure<T>(result: Result<T, String>) -> Result<T, String> {
    result.map_err(|_| SECRET_INPUT_FAILURE.to_owned())
}

/// Whether the display's first two keyboard levels can type a character.
#[cfg(target_os = "linux")]
fn mapped_character(driver: &ScreenDriver, character: char) -> bool {
    driver.supports_key_sym(text_keysym_of(character))
}

/// Types text through IBus when the browser owns X keyboard focus, and through
/// XTest otherwise.
///
/// Mapped characters never rewrite the keyboard map, including ASCII level-one
/// letters and Return/Tab; held modifiers are restored. A mixed string without
/// controls is committed wholly through the focused engine: IBus commits and
/// XTest keys are not ordered against each other, so sending some characters
/// on each transport can reorder the text. A mixed string carrying a newline or
/// tab keeps the bounded XTest transport so Return and Tab keep their key
/// semantics. Without an engine, when the browser does not own X focus, or for
/// a non-IBus client, the whole string keeps XTest.
#[cfg(target_os = "linux")]
fn type_text_with_input(
    driver: &ScreenDriver,
    input: Option<(&Input, u32)>,
    text: &str,
    cancel: &InjectCancel,
) -> Result<usize, String> {
    if cancel.is_cancelled() || text.is_empty() {
        return Ok(0);
    }
    if text
        .chars()
        .all(|character| mapped_character(driver, character))
    {
        return driver
            .type_mapped_text_cancellable(text, cancel)
            .map_err(|error| error.to_string());
    }
    // The string has an unmapped character. A newline or tab names a control
    // key, not literal text; IBus commits and XTest controls are not ordered,
    // so keep the bounded XTest transport rather than committing the control.
    if text
        .chars()
        .any(|character| matches!(character, '\n' | '\t'))
    {
        return driver
            .type_text_cancellable(text, cancel)
            .map_err(|error| error.to_string());
    }
    let Some((input, _)) = input
        .filter(|(input, browser)| input.focused() && driver.focused_process_in_group(*browser))
    else {
        return driver
            .type_text_cancellable(text, cancel)
            .map_err(|error| error.to_string());
    };
    commit_text_chunks(text, &mut |chunk| input.commit(chunk), cancel)
}

/// Commits one bounded chunk at a time through an input method.
///
/// Both the collected character buffer and each chunk are zeroed before this
/// returns, and a failure names neither the text, its length, nor its chunk
/// progress: the same path carries Vault secrets.
#[cfg(target_os = "linux")]
fn commit_text_chunks(
    text: &str,
    commit: &mut impl FnMut(&str) -> Result<(), String>,
    cancel: &InjectCancel,
) -> Result<usize, String> {
    let mut typed = 0;
    let mut characters: Vec<char> = text.chars().collect();
    let mut result = Ok(());
    {
        for chunk in characters.chunks(IBUS_CHUNK_CHARS) {
            if cancel.is_cancelled() {
                break;
            }
            let length = chunk.len();
            let mut chunk: String = chunk.iter().collect();
            let committed = commit(&chunk);
            chunk.zeroize();
            if let Err(error) = committed {
                result = Err(format!("the input method did not commit the text: {error}"));
                break;
            }
            typed += length;
        }
    }
    characters.zeroize();
    result.map(|()| typed)
}

#[cfg(not(target_os = "linux"))]
fn type_text_with_input(
    driver: &ScreenDriver,
    _input: Option<(&Input, u32)>,
    text: &str,
    _cancel: &InjectCancel,
) -> Result<usize, String> {
    driver.type_text(text).map_err(|error| error.to_string())
}

/// Opens the display and types text without holding a Tokio worker during the
/// synchronous X11 waits or the engine round trip.
async fn type_text_in_background(
    display: String,
    input: Option<(Arc<Input>, u32)>,
    text: zeroize::Zeroizing<String>,
    cancel: InjectCancel,
) -> Result<usize, String> {
    tokio::task::spawn_blocking(move || {
        crate::screen_driver::with_shared_driver(
            &display,
            |_| "the screen did not open".to_owned(),
            |driver| {
                let input = input
                    .as_ref()
                    .map(|(input, browser)| (input.as_ref(), *browser));
                type_text_with_input(driver, input, text.as_str(), &cancel)
            },
        )
    })
    .await
    .map_err(|error| format!("the text input task did not finish: {error}"))?
}

/// The result of one desktop action, before channel encoding.
#[derive(Clone, Debug)]
pub enum ScreenOutput {
    /// A screenshot in the Model's image format.
    Picture(Picture),
    /// The action's ordinary textual result.
    Text(String),
    /// A textual observation that also carries the single-window picture
    /// from the same call (a Local `app_observe` with `screenshot: true`).
    Observation {
        /// The observation text the Model reads.
        text: String,
        /// The bounded JPEG the same observation produced, when available.
        picture: Option<Picture>,
        /// The User's bounded window preview, when one was requested and
        /// available. This never enters the Model's picture slot.
        preview: Option<neha::computer::WindowPreview>,
    },
}

/// The desktop operations that differ between an isolated and a shared screen.
/// Implementations own input targeting. A shared backend must refuse input
/// whose target cannot be distinguished from Neha's own process tree.
pub trait ScreenBackend {
    /// The view-only byte stream returned to the channel bridge.
    type Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static;

    /// Whether this backend has a screen it can use.
    fn supports_screen(&self) -> bool;
    /// Reads the current platform permission observations.
    fn permissions(&self) -> Vec<PlatformPermission>;
    /// Takes a screenshot or performs one Bot action.
    fn perform(
        &self,
        bot: &str,
        command: &ScreenCommand,
    ) -> impl Future<Output = Result<ScreenOutput, String>> + Send;
    /// Injects viewer events in order, without starting a desktop.
    fn inject(&self, bot: &str, events: &[ControlEvent]) -> Result<(), InjectError>;
    /// Opens the authenticated, view-only picture stream for a Bot.
    fn watch(&self, bot: &str) -> impl Future<Output = Result<Self::Stream, String>> + Send;
}

impl Desktops {
    /// Runs one action with the Bot's locked folder for relative upload paths.
    ///
    /// The browser session and desktop mapping still key on the Bot's
    /// identifier; only a relative browser upload resolves below `bot_folder`.
    pub(crate) async fn perform_with_folder(
        &self,
        bot: &str,
        bot_folder: Option<&str>,
        command: &ScreenCommand,
    ) -> Result<ScreenOutput, String> {
        if command.is_app() {
            return Err("application refs require a Local Computer".into());
        }
        let display_number = self.display(bot).await.map_err(|e| e.to_string())?;
        let display = format!(":{display_number}");
        let text = match command {
            ScreenCommand::Screenshot => {
                return picture_when_ready(&display, Duration::from_secs(20))
                    .await
                    .map(ScreenOutput::Picture)
                    .map_err(|e| e.to_string());
            }
            ScreenCommand::Type { text } => {
                #[cfg(target_os = "linux")]
                let input = self.text_input_method(bot);
                #[cfg(not(target_os = "linux"))]
                let input: Option<(Arc<Input>, u32)> = None;
                let typed = type_text_in_background(
                    display.clone(),
                    input,
                    zeroize::Zeroizing::new(text.clone()),
                    InjectCancel::new(),
                )
                .await?;
                return Ok(ScreenOutput::Text(format!("typed {typed}")));
            }
            ScreenCommand::TypeSecret { text } => {
                #[cfg(target_os = "linux")]
                let input = self.text_input_method(bot);
                #[cfg(not(target_os = "linux"))]
                let input: Option<(Arc<Input>, u32)> = None;
                redact_secret_failure(
                    type_text_in_background(
                        display.clone(),
                        input,
                        zeroize::Zeroizing::new(text.as_str().to_owned()),
                        InjectCancel::new(),
                    )
                    .await,
                )?;
                return Ok(ScreenOutput::Text("done".into()));
            }
            ScreenCommand::Key { keys } => run_driver(display.clone(), {
                let keys = keys.clone();
                move |driver| driver.key_chord(&keys)
            })
            .await
            .map(|()| "done".into()),
            ScreenCommand::Pointer { pointer } => {
                let pointer = *pointer;
                run_driver(display.clone(), move |driver| driver.pointer(pointer))
                    .await
                    .map(|()| "done".into())
            }
            ScreenCommand::CursorPosition => {
                run_driver(display.clone(), |driver| driver.pointer_position())
                    .await
                    .map(|(x, y)| format!("{x},{y}"))
            }
            ScreenCommand::Wait { ms } => {
                // Opening the display before waiting preserves the refusal of a
                // wait on a missing screen.
                run_driver(display.clone(), |_| Ok(())).await?;
                tokio::time::sleep(Duration::from_millis(
                    (*ms).min(MAX_WAIT.as_millis() as u64),
                ))
                .await;
                Ok("done".into())
            }
            ScreenCommand::BrowserNavigate { .. }
            | ScreenCommand::BrowserSnapshot { .. }
            | ScreenCommand::BrowserAct { .. } => {
                return self.perform_browser(bot, bot_folder, command).await;
            }
            _ => return Err("unsupported Hosted screen action".into()),
        };
        text.map(ScreenOutput::Text).map_err(|e| e.to_string())
    }
}

/// Runs one synchronous display operation off the Tokio worker on the reused
/// connection for `display`.
#[cfg(target_os = "linux")]
async fn run_driver<T: Send + 'static>(
    display: String,
    work: impl FnOnce(&ScreenDriver) -> Result<T, crate::screen_driver::DriverError> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        crate::screen_driver::with_shared_driver(
            &display,
            |_| "the screen did not open".to_owned(),
            |driver| work(driver).map_err(|error| error.to_string()),
        )
    })
    .await
    .map_err(|error| format!("the screen input task did not finish: {error}"))?
}

/// A machine without an X server opens no display.
#[cfg(not(target_os = "linux"))]
async fn run_driver<T: Send + 'static>(
    _display: String,
    _work: impl FnOnce(&ScreenDriver) -> Result<T, crate::screen_driver::DriverError> + Send + 'static,
) -> Result<T, String> {
    Err("the screen did not open".to_owned())
}

impl ScreenBackend for Desktops {
    type Stream = crate::screen::DesktopStream;

    fn supports_screen(&self) -> bool {
        true
    }

    fn permissions(&self) -> Vec<PlatformPermission> {
        vec![]
    }

    async fn perform(&self, bot: &str, command: &ScreenCommand) -> Result<ScreenOutput, String> {
        self.perform_with_folder(bot, None, command).await
    }

    fn inject(&self, bot: &str, events: &[ControlEvent]) -> Result<(), InjectError> {
        let address = self
            .address(bot)
            .ok_or_else(|| InjectError::Protected("the desktop is not running".to_owned()))?;
        let display = format!(":{}", address.display);
        crate::screen_driver::with_shared_driver(
            &display,
            |error| InjectError::Protected(error.to_string()),
            |driver| {
                #[cfg(target_os = "linux")]
                let input = self.text_input_method(bot);
                // A failed release must not prevent the remaining held keys going up.
                let mut result = Ok(());
                for event in events {
                    #[cfg(target_os = "linux")]
                    let applied = match event {
                        ControlEvent::Text { text } => type_text_with_input(
                            driver,
                            input
                                .as_ref()
                                .map(|(input, browser)| (input.as_ref(), *browser)),
                            text,
                            &InjectCancel::new(),
                        )
                        .map(|_| ()),
                        _ => driver
                            .inject(event.clone())
                            .map_err(|error| error.to_string()),
                    };
                    #[cfg(not(target_os = "linux"))]
                    let applied = driver
                        .inject(event.clone())
                        .map_err(|error| error.to_string());
                    if let Err(error) = applied {
                        result = Err(InjectError::Protected(error));
                    }
                }
                result
            },
        )
    }

    async fn watch(&self, bot: &str) -> Result<Self::Stream, String> {
        self.attach(bot)
            .await
            .map(|(_, stream)| stream)
            .map_err(|e| e.to_string())
    }
}

impl Desktops {
    /// Injects one viewer event into one Bot's isolated desktop, stopping a
    /// long text submission at a cancellation boundary.
    pub(crate) fn inject_cancellable(
        &self,
        bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        let address = self
            .address(bot)
            .ok_or_else(|| InjectError::Protected("the desktop is not running".to_owned()))?;
        let display = format!(":{}", address.display);
        crate::screen_driver::with_shared_driver(
            &display,
            |error| InjectError::Protected(error.to_string()),
            |driver| {
                #[cfg(target_os = "linux")]
                if let ControlEvent::Text { text } = event {
                    let input = self.text_input_method(bot);
                    let typed = type_text_with_input(
                        driver,
                        input
                            .as_ref()
                            .map(|(input, browser)| (input.as_ref(), *browser)),
                        text,
                        cancel,
                    )
                    .map_err(InjectError::Protected)?;
                    return Ok(if typed == 0 && cancel.is_cancelled() {
                        InjectOutcome::Cancelled
                    } else {
                        InjectOutcome::Applied
                    });
                }
                driver
                    .inject_cancellable(event, cancel)
                    .map_err(|error| InjectError::Protected(error.to_string()))
            },
        )
    }

    /// Exposes the Hosted cancellable injection path to integration tests.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn inject_cancellable_for_test(
        &self,
        bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        self.inject_cancellable(bot, event, cancel)
    }
}

mod cli;
pub(crate) mod dsh_cua;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
mod local;
#[cfg(target_os = "macos")]
mod macos;
pub(crate) mod pacing;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod receivers;
mod rfb;
mod watch;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(target_os = "linux")]
mod wayland_capture;
#[cfg(target_os = "linux")]
mod wayland_capture_stream;
#[cfg(target_os = "linux")]
mod wayland_pipewire;
#[cfg(windows)]
mod windows;
pub use local::LocalApps;
pub use watch::LocalWatch;

/// The Local RFB framebuffer uses the dimensions of the bounded capture JPEG.
fn frame_point(x: u16, y: u16, width: u32, height: u32) -> Result<(u32, u32), String> {
    let display = (width, height);
    let frame = neha_computer::picture::fit(width, height);
    let point = (u32::from(x), u32::from(y));
    if point.0 >= frame.0 || point.1 >= frame.1 || width.max(height) > u32::from(u16::MAX) {
        return Err("pointer is outside the captured screen".into());
    }
    let (x, y) = neha_computer::picture::map_to_display(point, frame, display);
    Ok((u32::from(x), u32::from(y)))
}

/// The pixel shapes of the most recent Local capture.
///
/// `display` is the desktop the pixels were captured from; `frame` is the
/// bounded RFB frame the viewer received and sends pointer coordinates in.
/// Wayland's portal maps a viewer's frame coordinate into the screen-cast
/// stream's logical size, so it needs both shapes.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureShape {
    pub(crate) display: (u32, u32),
    pub(crate) frame: (u32, u32),
}

/// Which Local display a capture shape describes.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum CaptureScope {
    /// The portal-backed Wayland session.
    Wayland,
    /// One X11 display name.
    X11(String),
}

/// Identity of one watch's (or the portal's direct) capture shapes.
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct CaptureRegistration {
    registry: Arc<CaptureShapeRegistry>,
    scope: CaptureScope,
    id: u64,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct CaptureScopeShapes {
    /// Active watch registrations, keyed by watch id.
    watches: std::collections::BTreeMap<u64, CaptureShape>,
    /// The latest direct portal capture, valid only when no older watch made
    /// it stale and while no active watch owns the display.
    direct: Option<CaptureShape>,
}

#[cfg(target_os = "linux")]
type CaptureShapes = std::collections::HashMap<CaptureScope, CaptureScopeShapes>;

#[cfg(target_os = "linux")]
const DIRECT_CAPTURE_ID: u64 = 0;

/// Instance-scoped registry of active capture shapes for pointer mapping.
#[cfg(target_os = "linux")]
pub(crate) struct CaptureShapeRegistry {
    shapes: std::sync::Mutex<CaptureShapes>,
    next_id: std::sync::atomic::AtomicU64,
}

#[cfg(target_os = "linux")]
impl CaptureShapeRegistry {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            shapes: std::sync::Mutex::new(CaptureShapes::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst).max(1)
    }

    fn note(&self, scope: &CaptureScope, id: u64, shape: CaptureShape) {
        if shape.display.0 == 0 || shape.display.1 == 0 || shape.frame.0 == 0 || shape.frame.1 == 0
        {
            return;
        }
        if let Ok(mut shapes) = self.shapes.lock() {
            let entries = shapes.entry(scope.clone()).or_default();
            if id == DIRECT_CAPTURE_ID {
                // The latest direct capture replaces the previous direct slot;
                // it never accumulates entries of its own.
                entries.direct = Some(shape);
            } else {
                entries.watches.insert(id, shape);
                // A watch frame is what the viewer's pointer coordinates refer
                // to. It also supersedes any direct capture made before it, so a
                // stale direct shape can never resurface after the watch drops.
                entries.direct = None;
            }
        }
    }

    fn retire(&self, scope: &CaptureScope, id: u64) {
        if let Ok(mut shapes) = self.shapes.lock() {
            let empty = if let Some(entries) = shapes.get_mut(scope) {
                if id == DIRECT_CAPTURE_ID {
                    entries.direct = None;
                } else {
                    entries.watches.remove(&id);
                }
                entries.watches.is_empty() && entries.direct.is_none()
            } else {
                false
            };
            if empty {
                shapes.remove(scope);
            }
        }
    }

    /// Returns the shape active pointer mapping must use for one display.
    ///
    /// While any watch is active, its frame is what the viewer's coordinates
    /// refer to: conflicts between active watches fail closed (`None`), and a
    /// direct capture never creates a conflict with them. With no active watch,
    /// only the latest direct capture remains; a direct capture made before the
    /// most recent watch frame was retired by that frame, so an older direct
    /// shape cannot satisfy mapping after the watch drops.
    pub(crate) fn shape_for(&self, scope: &CaptureScope) -> Option<CaptureShape> {
        let shapes = self.shapes.lock().ok()?;
        let entries = shapes.get(scope)?;
        if !entries.watches.is_empty() {
            let mut values = entries.watches.values();
            let first = *values.next()?;
            return values.all(|shape| *shape == first).then_some(first);
        }
        entries.direct
    }

    /// Records one portal screenshot captured directly by the daemon.
    pub(crate) fn note_direct(&self, shape: CaptureShape) {
        self.note(&CaptureScope::Wayland, DIRECT_CAPTURE_ID, shape);
    }

    /// Returns the capture shape for the Wayland portal display.
    pub(crate) fn wayland_shape(&self) -> Option<CaptureShape> {
        self.shape_for(&CaptureScope::Wayland)
    }

    /// Clears the Wayland direct capture slot (used by tests).
    #[cfg(test)]
    pub(crate) fn clear_direct(&self) {
        self.retire(&CaptureScope::Wayland, DIRECT_CAPTURE_ID);
    }
}

#[cfg(target_os = "linux")]
static CAPTURE_SHAPES: std::sync::OnceLock<Arc<CaptureShapeRegistry>> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn global_capture_shapes() -> &'static Arc<CaptureShapeRegistry> {
    CAPTURE_SHAPES.get_or_init(|| Arc::new(CaptureShapeRegistry::new()))
}

#[cfg(target_os = "linux")]
impl CaptureRegistration {
    #[must_use]
    pub(crate) fn new(scope: CaptureScope) -> Self {
        Self::in_registry(Arc::clone(global_capture_shapes()), scope)
    }

    #[must_use]
    pub(crate) fn in_registry(registry: Arc<CaptureShapeRegistry>, scope: CaptureScope) -> Self {
        let id = registry.alloc_id();
        Self {
            registry,
            scope,
            id,
        }
    }

    /// Records the latest shape this registration captured.
    pub(crate) fn note(&self, shape: CaptureShape) {
        self.registry.note(&self.scope, self.id, shape);
    }

    /// Retires every shape this registration recorded. Idempotent.
    pub(crate) fn retire(&self) {
        self.registry.retire(&self.scope, self.id);
    }
}

/// Records one portal screenshot captured directly by the daemon.
#[cfg(target_os = "linux")]
pub(crate) fn note_direct_capture_shape(shape: CaptureShape) {
    global_capture_shapes().note_direct(shape);
}

/// Returns the capture shape for the Wayland portal display.
#[cfg(target_os = "linux")]
pub(crate) fn wayland_capture_shape() -> Option<CaptureShape> {
    global_capture_shapes().wayland_shape()
}

/// The screen selected by the Local Computer's desktop session.
pub struct LocalScreen {
    display: Option<String>,
    /// On Linux a Wayland session has no X11 display to name; its screen goes
    /// through the desktop portal instead.
    #[cfg(target_os = "linux")]
    wayland: bool,
}

// Input belongs to the physical desktop. A channel reconnect cannot discard
// a release that a lock screen or permission change temporarily prevented.
static LOCAL_RELEASES: std::sync::Mutex<Vec<ControlEvent>> = std::sync::Mutex::new(Vec::new());

/// Clears releases a closed Wayland portal session already put back up.
///
/// The compositor releases the virtual keys and buttons of a closed session,
/// so a synthetic release that could not be delivered before the close is no
/// longer owed. Keeping it would make the next control period retry it and
/// reopen the consent dialog.
#[cfg(target_os = "linux")]
fn clear_local_releases() {
    if let Ok(mut pending) = LOCAL_RELEASES.lock() {
        pending.clear();
    }
}

fn settle_releases(
    pending: &mut Vec<ControlEvent>,
    mut inject: impl FnMut(ControlEvent) -> Result<(), String>,
) -> Result<(), String> {
    let mut result = Ok(());
    pending.retain(|event| match inject(event.clone()) {
        Ok(()) => false,
        Err(reason) => {
            result = Err(format!("Local input awaits a safe release: {reason}"));
            true
        }
    });
    result
}

/// Posts events in cancellation-safe groups.
///
/// `paired` means the slice is a sequence of down/up pairs (synthesized text
/// key events): cancellation is checked only before each pair, so a key that
/// went down always gets its matching up even if cancellation arrives between
/// them. Otherwise each event is posted atomically, with cancellation checked
/// before it. Returns whether anything was posted.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn post_cancellable_events<T>(
    events: &[T],
    paired: bool,
    mut cancelled: impl FnMut() -> bool,
    mut post: impl FnMut(&T),
) -> bool {
    let mut posted = false;
    if paired {
        for pair in events.as_chunks::<2>().0 {
            if cancelled() {
                break;
            }
            for event in pair {
                post(event);
                posted = true;
            }
        }
    } else {
        for event in events {
            if cancelled() {
                break;
            }
            post(event);
            posted = true;
        }
    }
    posted
}

/// The modifier keysyms one viewer holds down for a local backend's flags.
///
/// Each side is tracked by its keysym bit, so releasing right Shift keeps a
/// held left Shift. A backend commits the next state only when the event that
/// changed it actually reached the desktop; a cancelled press must not leave a
/// modifier stuck here.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModifierState {
    modifiers: u16,
}

#[cfg(any(target_os = "macos", test))]
impl ModifierState {
    /// Applies one key event's modifier bit.
    pub(crate) fn update(&mut self, event: &ControlEvent) {
        if let ControlEvent::Key { keysym, pressed } = event
            && (0xffe1..=0xffec).contains(keysym)
        {
            let bit: u16 = 1 << (*keysym - 0xffe1);
            if *pressed {
                self.modifiers |= bit;
            } else {
                self.modifiers &= !bit;
            }
        }
    }

    pub(crate) fn modifiers(self) -> u16 {
        self.modifiers
    }
}

/// Whether a local backend may commit its next flags and pressed state.
///
/// A press commits only when it actually reached the desktop; a release always
/// cleans its modifier bit even when delivery failed or was cancelled, so an
/// old controller's modifier cannot leak into the next one.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn commits_local_state(outcome: &Result<InjectOutcome, String>, release: bool) -> bool {
    release || matches!(outcome, Ok(InjectOutcome::Applied))
}

impl LocalScreen {
    /// Settle any held input before the screen can be used by another actor.
    pub fn release_held(&self, held: &mut crate::HeldInput) -> Result<(), String> {
        self.release_held_for(0, held)
    }

    /// Settles held input on behalf of one input channel owner.
    ///
    /// The owner fences Wayland synthetic releases: a late release from an
    /// old channel is a no-op when a newer channel owns the portal session,
    /// instead of injecting a release into the new controller's session.
    pub(crate) fn release_held_for(
        &self,
        owner: u64,
        held: &mut crate::HeldInput,
    ) -> Result<(), String> {
        let mut pending = LOCAL_RELEASES
            .lock()
            .map_err(|_| "Local input state unavailable")?;
        pending.extend(held.releases());
        settle_releases(&mut pending, |event| {
            self.inject_event_for_owner(event, &InjectCancel::new(), owner)
                .map(|_| ())
                .map_err(InjectError::into_message)
        })
    }

    /// Closes any cached portal remote-control session for this screen.
    ///
    /// A Wayland portal grant is process-wide, so letting it live until the
    /// daemon exits would keep remote control authorized after the viewer
    /// gave control back. The other platforms hold no such session.
    pub fn close_input_session(&self) -> Result<(), String> {
        self.close_input_session_for(0, None).map(|_| ())
    }

    /// Closes the portal session this input channel owns.
    ///
    /// The owner identity, tracked in the portal bridge, closes the owner's
    /// last-opened session even when the caller's epoch is stale (its open may
    /// have completed after a timeout), invalidates that owner's pending
    /// consent request, and leaves another owner's session or open alone.
    pub(crate) fn close_input_session_for(
        &self,
        owner: u64,
        expected_epoch: Option<u64>,
    ) -> Result<bool, String> {
        #[cfg(target_os = "linux")]
        if self.wayland {
            return Ok(settle_closed_portal(wayland::close_input_session(
                owner,
                expected_epoch,
            )?));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (owner, expected_epoch);
        Ok(false)
    }

    /// Selects the session's screen: the desktop portal on Wayland, otherwise
    /// the X11 display named by `DISPLAY`.
    #[must_use]
    pub fn from_environment() -> Self {
        #[cfg(target_os = "linux")]
        if wayland::session_is_wayland() {
            return Self {
                display: None,
                wayland: true,
            };
        }
        Self::new(std::env::var("DISPLAY").ok())
    }

    /// Selects an X11 display explicitly, without changing the process
    /// environment.
    #[must_use]
    pub fn new(display: Option<String>) -> Self {
        Self {
            display: display.filter(|d| !d.is_empty()),
            #[cfg(target_os = "linux")]
            wayland: false,
        }
    }

    /// Checks the current desktop in the disposable `probe-screen` process.
    pub fn probe(&self) -> std::io::Result<()> {
        #[cfg(target_os = "linux")]
        if self.wayland {
            return wayland::probe().map_err(std::io::Error::other);
        }
        #[cfg(target_os = "linux")]
        {
            let display = self
                .display
                .as_deref()
                .ok_or_else(|| std::io::Error::other("this Computer has no screen"))?;
            crate::screen_driver::with_shared_driver(display, std::io::Error::other, |_driver| {
                Ok(())
            })
        }
        #[cfg(not(target_os = "linux"))]
        self.watch_picture().map(drop)
    }

    fn raw_picture(&self) -> std::io::Result<neha_computer::picture::CapturedPicture> {
        #[cfg(target_os = "linux")]
        let picture = if self.wayland {
            wayland::capture().map_err(std::io::Error::other)?
        } else {
            let display = self
                .display
                .as_deref()
                .ok_or_else(|| std::io::Error::other("this Computer has no screen"))?;
            let (rgb, width, height) = crate::screen_driver::with_shared_driver(
                display,
                std::io::Error::other,
                |driver| driver.raw_rgb().map_err(std::io::Error::other),
            )?;
            neha_computer::picture::encode_captured(rgb, width, height)
                .map_err(std::io::Error::other)?
        };
        #[cfg(windows)]
        let picture = windows::capture()?;
        #[cfg(target_os = "macos")]
        let picture = macos::capture()?;
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        return Err(std::io::Error::other("screen capture is unavailable"));
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        Ok(picture)
    }

    fn watch_picture(&self) -> std::io::Result<Picture> {
        watch::visible_picture(self.raw_picture()?)
    }

    /// Checks input targeting and injection on the selected desktop without sending input.
    #[must_use]
    pub fn control_available(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.wayland {
            // The portal's consent dialog is requested on first use, not here.
            return wayland::control_available();
        }
        #[cfg(target_os = "linux")]
        return self
            .display
            .as_deref()
            .is_some_and(linux::control_available);
        #[cfg(windows)]
        return windows::control_available();
        #[cfg(target_os = "macos")]
        return macos::control_available();
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        false
    }

    /// Injects one viewer event, stopping at a cancellation boundary.
    pub(crate) fn inject_event(
        &self,
        event: ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        self.inject_event_for_owner(event, cancel, 0)
    }

    /// Injects one viewer event on behalf of one input channel owner.
    fn inject_event_for_owner(
        &self,
        event: ControlEvent,
        cancel: &InjectCancel,
        owner: u64,
    ) -> Result<InjectOutcome, InjectError> {
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (cancel, owner);
        #[cfg(target_os = "linux")]
        if self.wayland {
            return wayland::inject(event, cancel, owner);
        }
        #[cfg(target_os = "linux")]
        return linux::inject(
            self.display.as_deref().ok_or_else(|| {
                InjectError::Protected("this Computer has no X11 display".to_owned())
            })?,
            event,
            cancel,
        );
        #[cfg(windows)]
        return windows::inject(event, cancel);
        #[cfg(target_os = "macos")]
        return macos::inject(event, cancel);
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            Err(InjectError::Protected(
                "Local input is unavailable".to_owned(),
            ))
        }
    }

    /// Injects one viewer control event, settling any pending release first.
    pub(crate) fn inject_control_event(
        &self,
        owner: u64,
        event: ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        // A release that already landed must not even settle pending input:
        // the release job owns what is still down.
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        self.release_held_for(owner, &mut crate::HeldInput::default())
            .map_err(InjectError::Protected)?;
        self.inject_event_for_owner(event, cancel, owner)
    }
}

#[cfg(target_os = "linux")]
fn settle_closed_portal(outcome: wayland::CloseOutcome) -> bool {
    if matches!(outcome, wayland::CloseOutcome::Closed) {
        clear_local_releases();
        true
    } else {
        false
    }
}

impl ScreenBackend for LocalScreen {
    type Stream = LocalWatch;

    fn supports_screen(&self) -> bool {
        self.probe().is_ok()
    }

    fn permissions(&self) -> Vec<PlatformPermission> {
        let kinds: &[&str] = if cfg!(target_os = "linux") {
            &["atspi", "portal_screencast"]
        } else if cfg!(target_os = "macos") {
            &["accessibility", "screen_recording"]
        } else {
            &[]
        };
        kinds
            .iter()
            .map(|kind| PlatformPermission {
                kind: (*kind).into(),
                state: {
                    #[cfg(target_os = "macos")]
                    if *kind == "screen_recording" {
                        macos::permission()
                    } else {
                        macos::accessibility_permission()
                    }
                    #[cfg(not(target_os = "macos"))]
                    // A portal grants screen capture and remote control through
                    // its own user dialog; there is no queryable grant state
                    // to report here, so it stays unknown rather than granted.
                    "unknown"
                }
                .into(),
            })
            .collect()
    }

    async fn perform(&self, _: &str, command: &ScreenCommand) -> Result<ScreenOutput, String> {
        if matches!(command, ScreenCommand::Screenshot) {
            // A Local Linux screenshot reads the display directly on X11 and
            // through the portal on Wayland, before any first paint. Capturing
            // and encoding pixels is blocking I/O and CPU, so it runs off the
            // Tokio worker.
            let display = self.display.clone();
            #[cfg(target_os = "linux")]
            let wayland = self.wayland;
            let picture = tokio::task::spawn_blocking(move || {
                #[cfg(target_os = "linux")]
                {
                    let screen = LocalScreen { display, wayland };
                    screen
                        .raw_picture()
                        .map(|frame| frame.picture)
                        .map_err(|error| error.to_string())
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let screen = LocalScreen { display };
                    screen.watch_picture().map_err(|error| error.to_string())
                }
            })
            .await
            .map_err(|error| format!("the screen capture task did not finish: {error}"))??;
            Ok(ScreenOutput::Picture(picture))
        } else {
            Err("Local desktop actions require a verified application target".into())
        }
    }

    fn inject(&self, _: &str, events: &[ControlEvent]) -> Result<(), InjectError> {
        self.release_held(&mut crate::HeldInput::default())
            .map_err(InjectError::Protected)?;
        for event in events {
            self.inject_event(event.clone(), &InjectCancel::new())?;
        }
        Ok(())
    }

    async fn watch(&self, _: &str) -> Result<Self::Stream, String> {
        #[cfg(target_os = "linux")]
        if self.display.is_none() && !self.wayland {
            return Err("this Computer has no screen".to_owned());
        }
        LocalWatch::open(self).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    #[test]
    fn a_failed_release_survives_until_its_own_target_can_accept_it() {
        let up = ControlEvent::Key {
            keysym: 0xffe1,
            pressed: false,
        };
        let click = ControlEvent::Button {
            button: 1,
            pressed: false,
        };
        let mut outstanding = vec![up.clone(), click];
        assert!(
            settle_releases(&mut outstanding, |event| if event == up {
                Err("uncertain focus".into())
            } else {
                Ok(())
            })
            .is_err()
        );
        assert_eq!(outstanding, [up]);
        assert!(settle_releases(&mut outstanding, |_| Ok(())).is_ok());
        assert!(outstanding.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_confirmed_portal_close_clears_pending_synthetic_releases() {
        let pending = ControlEvent::Key {
            keysym: 0xffe1,
            pressed: false,
        };
        LOCAL_RELEASES.lock().unwrap().push(pending.clone());
        assert!(
            !settle_closed_portal(wayland::CloseOutcome::Stale),
            "a stale close (or nothing to close) leaves a newer session's releases alone"
        );
        assert_eq!(
            LOCAL_RELEASES.lock().unwrap().as_slice(),
            std::slice::from_ref(&pending)
        );
        assert!(!settle_closed_portal(wayland::CloseOutcome::NothingOpen));
        assert_eq!(LOCAL_RELEASES.lock().unwrap().as_slice(), [pending]);

        assert!(
            settle_closed_portal(wayland::CloseOutcome::Closed),
            "closing the session released its virtual keys"
        );
        assert!(
            LOCAL_RELEASES.lock().unwrap().is_empty(),
            "a closed portal session no longer owes synthetic releases"
        );
    }
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_chunked_secret_commit_does_not_leak_the_secret_or_its_length() {
        let secret = "vault-pass-".repeat(400);
        assert!(secret.chars().count() > IBUS_CHUNK_CHARS);
        let total = secret.chars().count();
        let cancel = InjectCancel::new();
        let mut chunks = 0;
        let first_chunk = IBUS_CHUNK_CHARS.to_string();
        let second_chunk = (total - IBUS_CHUNK_CHARS).to_string();
        let total_chars = total.to_string();
        let error = commit_text_chunks(
            &secret,
            &mut |chunk| {
                chunks += 1;
                assert!(!chunk.is_empty());
                if chunks == 2 {
                    Err("the IBus engine does not have focus".to_owned())
                } else {
                    Ok(())
                }
            },
            &cancel,
        )
        .expect_err("the second chunk fails");
        assert_eq!(chunks, 2, "the failure happened on the second chunk");
        for leaked in [
            secret.as_str(),
            "vault-pass",
            first_chunk.as_str(),
            second_chunk.as_str(),
            total_chars.as_str(),
            "chunk",
            "2/2",
        ] {
            assert!(
                !error.contains(leaked),
                "the error leaked {leaked:?}: {error}"
            );
        }

        let redacted = redact_secret_failure::<usize>(Err(error)).unwrap_err();
        assert_eq!(redacted, "the input method did not commit the secret");
        assert!(!redacted.contains(secret.as_str()));
        assert!(!redacted.contains(&secret.chars().count().to_string()));
    }

    #[test]
    fn a_secret_failure_is_redacted_even_when_the_inner_error_names_the_length() {
        let secret = "hunter2-password";
        let length = secret.chars().count();
        let error =
            format!("the input method did not commit chunk 2/3 ({length} chars) for {secret}");
        let redacted = redact_secret_failure::<usize>(Err(error)).unwrap_err();
        assert_eq!(redacted, "the input method did not commit the secret");
        assert!(!redacted.contains(secret));
        assert!(!redacted.contains(&length.to_string()));
    }
}

#[cfg(test)]
mod event_cancel_tests {
    use std::cell::{Cell, RefCell};

    use super::{ModifierState, commits_local_state, post_cancellable_events};
    use crate::screen_backend::InjectOutcome;
    use neha_computer::channel::ControlEvent;

    #[test]
    fn a_cancelled_press_never_pollutes_the_modifier_state() {
        let press = ControlEvent::Key {
            keysym: 0xffe1,
            pressed: true,
        };
        let mut current = ModifierState::default();
        let mut next = current;
        next.update(&press);
        assert_ne!(next.modifiers(), 0);
        assert!(
            !commits_local_state(&Ok(InjectOutcome::Cancelled), false),
            "a cancelled press commits nothing"
        );
        assert_eq!(current.modifiers(), 0);
        assert!(commits_local_state(&Ok(InjectOutcome::Applied), false));
        assert!(commits_local_state(&Ok(InjectOutcome::Cancelled), true));
        assert!(commits_local_state(
            &Err("the release failed".to_owned()),
            true
        ));
        assert!(!commits_local_state(
            &Err("the press failed".to_owned()),
            false
        ));

        current = next;
        assert_ne!(current.modifiers(), 0);
        let release = ControlEvent::Key {
            keysym: 0xffe1,
            pressed: false,
        };
        next = current;
        next.update(&release);
        assert_eq!(next.modifiers(), 0);
        // A cancelled release still cleans the modifier bit.
        assert!(commits_local_state(&Ok(InjectOutcome::Cancelled), true));
        current = next;
        assert_eq!(current.modifiers(), 0);
    }

    #[test]
    fn paired_text_events_are_never_split_between_key_down_and_key_up() {
        let events = ["down-1", "up-1", "down-2", "up-2", "down-3", "up-3"];
        let cancelled = Cell::new(false);
        let posted = RefCell::new(Vec::new());
        let any = post_cancellable_events(
            &events,
            true,
            || cancelled.get(),
            |event| {
                posted.borrow_mut().push(*event);
                if *event == "down-1" {
                    // Cancellation arriving mid-pair must still post the
                    // matching up before the next pair is skipped.
                    cancelled.set(true);
                }
            },
        );
        assert!(any);
        assert_eq!(*posted.borrow(), ["down-1", "up-1"]);
    }

    #[test]
    fn cancelled_before_a_pair_posts_nothing() {
        let events = ["down-1", "up-1"];
        let posted = RefCell::new(Vec::new());
        let any = post_cancellable_events(
            &events,
            true,
            || true,
            |event| posted.borrow_mut().push(*event),
        );
        assert!(!any);
        assert!(posted.borrow().is_empty());
    }

    #[test]
    fn an_odd_trailing_paired_event_is_never_posted_alone() {
        let events = ["down-1", "up-1", "down-2"];
        let posted = RefCell::new(Vec::new());
        let any = post_cancellable_events(
            &events,
            true,
            || false,
            |event| posted.borrow_mut().push(*event),
        );
        assert!(any);
        assert_eq!(*posted.borrow(), ["down-1", "up-1"]);
    }

    #[test]
    fn unpaired_atomic_events_check_cancellation_before_each_event() {
        let events = ["key-down", "key-up"];
        let cancelled = Cell::new(false);
        let posted = RefCell::new(Vec::new());
        let any = post_cancellable_events(
            &events,
            false,
            || cancelled.get(),
            |event| {
                posted.borrow_mut().push(*event);
                cancelled.set(true);
            },
        );
        assert!(any);
        assert_eq!(
            *posted.borrow(),
            ["key-down"],
            "the first whole event was posted; the next event checks cancellation"
        );
    }
}
