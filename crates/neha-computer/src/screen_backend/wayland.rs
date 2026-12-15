//! The Wayland Local screen through the desktop portal.
//!
//! Wayland gives an ordinary application no screen-wide capture or global
//! input injection API. Both go through the desktop portal
//! (`org.freedesktop.portal.Desktop`): `Screenshot` returns one screenshot file
//! per request, and `RemoteDesktop` injects keyboard and pointer events into a
//! session shared with `ScreenCast`.
//!
//! Capture is a bounded snapshot loop, not a PipeWire stream: every frame is
//! one `Screenshot` request whose PNG or JPEG file is decoded and re-encoded as
//! a [`Picture`]. This build does not link the PipeWire client libraries, so a
//! ScreenCast stream's buffers are never consumed; the ScreenCast session
//! contributes only the stream id and logical size that absolute portal
//! pointer coordinates are relative to.
//!
//! # Security boundary
//!
//! On X11 this Computer resolves the window and process an event would reach
//! and refuses Neha's own process tree before injecting. Wayland offers no
//! equivalent: an application cannot ask which window or process the
//! compositor will deliver injected input to, so this backend cannot exclude
//! Neha's own windows and helpers. The portal's user permission is the
//! security boundary for Wayland input. Do not describe Wayland control as
//! keeping the X11 process-target check; it does not.
//!
//! Because that boundary cannot verify the target, the Local Wayland screen is
//! **read-only by default**: [`control_available`] answers false and no input
//! is injected. Only when the machine's owner explicitly accepts the unfenced
//! risk with `NEHA_WAYLAND_UNFENCED_CONTROL=1` in the daemon's environment does
//! the portal remote-control session open.
//!
//! # Session bridge
//!
//! `LocalScreen` is synchronous and created per call, while portal calls are
//! asynchronous and the input session is worth keeping: creating it makes the
//! portal show its consent dialog. One process-global thread owns a small Tokio
//! runtime, the portal proxies and the cached input session. Synchronous
//! callers hand it commands and wait with a bounded timeout, so a stuck portal
//! or an unanswered dialog cannot hold a caller forever.
//!
//! A granted remote-control session belongs to one control period, not to the
//! process: [`close_input_session`] closes it and clears the cache when
//! control releases, the viewer departs, or the daemon's channel ends, so the
//! system grant is never retained until the daemon exits. If the portal does
//! not confirm the close in time, the session is retained in a closing state:
//! new input and a replacement session are refused, and the next release,
//! departure, or channel end retries the close.
//!
//! # Capture and pointer coordinates
//!
//! This build does not link the PipeWire client libraries, so frames come from
//! the portal's `Screenshot` request. Pointer coordinates come from the
//! `ScreenCast` stream's logical size. The two only describe the same display
//! when their shapes agree: a screenshot of a joined multi-monitor desktop has
//! a different aspect ratio from the single-monitor stream. Capture and
//! pointer mapping therefore refuse a shape mismatch instead of clicking at a
//! scaled coordinate.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, NotifyKeyboardKeysymOptions, NotifyPointerAxisDiscreteOptions,
    NotifyPointerButtonOptions, NotifyPointerMotionAbsoluteOptions, RemoteDesktop,
    SelectDevicesOptions, StartOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::screenshot::{ScreenshotOptions, ScreenshotProxy};
use ashpd::desktop::{PersistMode, Session};

use crate::Picture;
use crate::channel::ControlEvent;
use crate::screen_backend::{
    CaptureShape, InjectCancel, InjectError, InjectOutcome, capture_shape,
};
use crate::screen_driver::text_keysym_of;

/// How long the bridge waits for one portal screenshot before reporting it.
///
/// The capture child's frame request times out after five seconds; this leaves
/// it time to report the portal error through the frame pipe.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a caller waits for a screenshot, including reply delivery.
const CAPTURE_WAIT: Duration = Duration::from_millis(4_500);
/// How long the portal interfaces may take to answer the availability probe.
///
/// The daemon abandons its `probe-screen` child after two seconds, so the
/// bridge and its caller stay inside that bound while leaving the session bus
/// time to activate the portal on a cold session.
const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
/// How long a caller waits for the availability probe.
const PROBE_WAIT: Duration = Duration::from_millis(1_700);
/// How long a caller waits for one input event, including a pending consent
/// dialog. The dialog may outlive this wait; the bridge keeps the session
/// request running and a later event succeeds after approval.
const INPUT_WAIT: Duration = Duration::from_secs(10);
/// How long the portal may take to answer the remote-control session request,
/// including the user's consent dialog.
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// How long after a refused or failed session request input waits before
/// asking the portal again. Without it a cancelled dialog would reopen on every
/// pointer move.
const INIT_RETRY: Duration = Duration::from_secs(10);
/// How long one portal input notification may take.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a caller waits for the portal session to close.
///
/// Slightly longer than the close's own timeout so the task's real refusal is
/// delivered instead of reporting the caller-side timeout first.
const CLOSE_WAIT: Duration = Duration::from_secs(4);
/// Extra wait per character for a long text submission.
///
/// A text event sends a press and a release per character, so a bounded long
/// submission is thousands of portal round trips. Without this budget it would
/// time out as if the consent dialog never answered.
const TEXT_STEP_WAIT: Duration = Duration::from_millis(6);
/// How many characters one text task types before yielding to portal capture
/// and session-close tasks.
const TEXT_YIELD_EVERY: usize = 16;
/// Largest screenshot file read from the portal.
const MAX_SCREENSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// Largest edge a portal screenshot may have before it is refused.
const MAX_IMAGE_EDGE: u32 = 16_384;
/// Largest allocation the bounded screenshot decode may make.
const MAX_IMAGE_ALLOC: u64 = 512 * 1024 * 1024;

/// Returns whether the daemon's environment selects the Wayland backend.
///
/// `WAYLAND_DISPLAY` or `XDG_SESSION_TYPE=wayland` names a Wayland session.
/// `NEHA_SCREEN_BACKEND=wayland` or `NEHA_SCREEN_BACKEND=x11` overrides
/// detection, which lets a Wayland-session user whose portal is missing use
/// the X11 display (XWayland) instead.
pub(crate) fn session_is_wayland() -> bool {
    let read = |name: &str| std::env::var(name).ok();
    selected(
        read("WAYLAND_DISPLAY").as_deref(),
        read("XDG_SESSION_TYPE").as_deref(),
        read("NEHA_SCREEN_BACKEND").as_deref(),
    )
}

/// The pure decision behind [`session_is_wayland`].
fn selected(
    wayland_display: Option<&str>,
    session_type: Option<&str>,
    backend: Option<&str>,
) -> bool {
    fn non_empty(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|value| !value.is_empty())
    }
    match non_empty(backend).map(str::to_ascii_lowercase).as_deref() {
        Some("wayland") => true,
        Some("x11") => false,
        _ => {
            non_empty(wayland_display).is_some()
                || non_empty(session_type)
                    .is_some_and(|value| value.eq_ignore_ascii_case("wayland"))
        }
    }
}

/// Captures one portal screenshot as a bounded picture.
pub(crate) fn capture() -> Result<Picture, String> {
    bridge()?.capture()
}

/// Checks that the portal can take screenshots.
pub(crate) fn probe() -> Result<(), String> {
    let status = bridge()?.probe()?;
    if !status.screenshot {
        return Err("the desktop portal's Screenshot interface is unavailable".to_owned());
    }
    Ok(())
}

/// Whether the portal exposes the input interfaces control needs.
///
/// The probe checks that `RemoteDesktop` (version 2 or later, which has keysym
/// input) and `ScreenCast` answer on the session bus without opening the
/// consent dialog. It is therefore optimistic: the user's approval is requested
/// by the portal when control first injects an input. It is also gated on the
/// owner's explicit unfenced-control opt-in: Wayland cannot verify the input
/// target, so the Local screen is read-only unless
/// `NEHA_WAYLAND_UNFENCED_CONTROL=1` is set.
pub(crate) fn control_available() -> bool {
    unfenced_control_enabled()
        && bridge()
            .and_then(|bridge| bridge.probe())
            .is_ok_and(|status| status.control)
}

/// Whether the machine's owner explicitly accepted unfenced Wayland control.
///
/// Wayland cannot verify which window or process input reaches, so control is
/// off by default. `NEHA_WAYLAND_UNFENCED_CONTROL=1` (or `true`) in the
/// daemon's environment is the owner's explicit acceptance of that risk.
pub(crate) fn unfenced_control_enabled() -> bool {
    enabled(
        std::env::var("NEHA_WAYLAND_UNFENCED_CONTROL")
            .ok()
            .as_deref(),
    )
}

fn enabled(value: Option<&str>) -> bool {
    value.is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true"))
}

/// Injects one viewer event through the portal's remote-control session.
///
/// An event the portal cannot name, or a session still waiting for consent, is
/// [`InjectError::Unsupported`] so the control route stays alive for the next
/// event. A screenshot/stream shape mismatch is [`InjectError::Protected`]:
/// coordinates cannot be mapped safely, so control ends instead of clicking at
/// a guessed position. A release that could not be delivered stays in the
/// daemon's held input and is retried rather than dropped.
pub(crate) fn inject(
    event: ControlEvent,
    cancel: &InjectCancel,
) -> Result<InjectOutcome, InjectError> {
    clear_last_inject_epoch();
    // A release that landed before the backend started must not open a
    // consent dialog, touch the portal, or send input.
    if cancel.is_cancelled() {
        return Ok(InjectOutcome::Cancelled);
    }
    if !unfenced_control_enabled() {
        return Err(InjectError::Protected(
            "Wayland Local control is read-only; the machine's owner must set NEHA_WAYLAND_UNFENCED_CONTROL=1 to accept unfenced input"
                .to_owned(),
        ));
    }
    validate_event(&event)?;
    if is_noop(&event) {
        return Ok(InjectOutcome::Applied);
    }
    let bridge = bridge().map_err(InjectError::Protected)?;
    let (result, epoch) = bridge.inject(event, cancel);
    if let Some(epoch) = epoch {
        record_last_inject_epoch(epoch);
    }
    result
}

/// Closes the cached portal remote-control session and forgets it.
///
/// `expected_epoch` limits a close to the exact portal session a caller used:
/// a stale worker thread that outlived its control period names the old epoch
/// and cannot close a newer session opened by a reconnected channel. `None`
/// closes whichever session is cached. Returns whether a session was actually
/// closed, so the caller knows the compositor released that session's virtual
/// keys.
///
/// A process that never opened the portal has nothing to close and does not
/// start the bridge thread.
pub(crate) fn close_input_session(expected_epoch: Option<u64>) -> Result<CloseOutcome, String> {
    let Some(bridge) = BRIDGE.get() else {
        return Ok(CloseOutcome::NothingOpen);
    };
    match bridge {
        Ok(bridge) => bridge.close_input_session(expected_epoch),
        Err(_) => Ok(CloseOutcome::NothingOpen),
    }
}

/// What one close request did to the cached Wayland session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseOutcome {
    /// The matching session was confirmed closed.
    Closed,
    /// No session was cached; there was nothing to close.
    NothingOpen,
    /// The cached session has a different epoch, so the close did nothing.
    Stale,
}

// The portal session epoch the last injection on this thread used.
thread_local! {
    static LAST_INJECT_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn clear_last_inject_epoch() {
    LAST_INJECT_EPOCH.with(|epoch| epoch.set(None));
}

fn record_last_inject_epoch(epoch: u64) {
    LAST_INJECT_EPOCH.with(|cell| cell.set(Some(epoch)));
}

/// Takes the portal session epoch the most recent `inject` call on this thread
/// used or opened, so the daemon's input backend can target its close at that
/// session.
#[cfg(any(feature = "daemon", test))]
pub(crate) fn take_last_inject_epoch() -> Option<u64> {
    LAST_INJECT_EPOCH.with(|epoch| epoch.take())
}

/// Whether an event asks for no input at all.
fn is_noop(event: &ControlEvent) -> bool {
    matches!(event, ControlEvent::Text { text } if text.is_empty())
        || matches!(event, ControlEvent::Wheel { delta, dx } if *delta == 0 && *dx == 0)
}

/// Whether an event only lifts input a session may hold down.
///
/// Such a release must never open a fresh portal consent session: a session
/// that is not open holds no virtual keys, and the compositor releases what a
/// closed session held.
fn is_synthetic_release(event: &ControlEvent) -> bool {
    matches!(
        event,
        ControlEvent::Key { pressed: false, .. } | ControlEvent::Button { pressed: false, .. }
    )
}

/// How long one input event may wait for its portal reply.
fn input_wait_for(event: &ControlEvent) -> Duration {
    match event {
        ControlEvent::Text { text } => {
            INPUT_WAIT + TEXT_STEP_WAIT.saturating_mul(text.chars().count() as u32)
        }
        _ => INPUT_WAIT,
    }
}

/// Refuses an event that no portal could inject, before touching the session.
fn validate_event(event: &ControlEvent) -> Result<(), InjectError> {
    match event {
        ControlEvent::Button { button, .. } => evdev_button(*button)
            .map(|_| ())
            .map_err(InjectError::Unsupported),
        ControlEvent::Key { keysym, .. } => portal_keysym(*keysym)
            .map(|_| ())
            .map_err(InjectError::Unsupported),
        ControlEvent::Text { text } => text
            .chars()
            .try_for_each(|character| portal_keysym(text_keysym_of(character)).map(|_| ()))
            .map_err(InjectError::Unsupported),
        ControlEvent::Pointer { .. } | ControlEvent::Wheel { .. } => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PortalStatus {
    screenshot: bool,
    control: bool,
}

enum Command {
    Capture {
        reply: Sender<Result<Picture, String>>,
    },
    Probe {
        reply: Sender<Result<PortalStatus, String>>,
    },
    Inject {
        sent_at: Instant,
        event: ControlEvent,
        cancel: InjectCancel,
        reply: Sender<(Result<InjectOutcome, InjectError>, Option<u64>)>,
    },
    CloseSession {
        expected_epoch: Option<u64>,
        reply: Sender<Result<CloseOutcome, String>>,
    },
}

/// The process-global portal bridge.
struct Bridge {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
}

static BRIDGE: OnceLock<Result<Bridge, String>> = OnceLock::new();

fn bridge() -> Result<&'static Bridge, String> {
    match BRIDGE.get_or_init(Bridge::start) {
        Ok(bridge) => Ok(bridge),
        Err(error) => Err(error.clone()),
    }
}

impl Bridge {
    fn start() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("the Wayland portal runtime could not start: {error}"))?;
        let (commands, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("neha-wayland-portal".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let portal = Arc::new(Portal::default());
                    while let Some(command) = receiver.recv().await {
                        // Every command runs as its own task on the single
                        // portal runtime. A 60-second consent wait or a long
                        // text submission therefore cannot starve a capture or
                        // a close request; the state lock is only ever held
                        // across short bookkeeping, never across a portal call.
                        let portal = Arc::clone(&portal);
                        match command {
                            Command::Capture { reply } => {
                                tokio::spawn(async move {
                                    let result = tokio::time::timeout(
                                        CAPTURE_TIMEOUT,
                                        portal.capture_screenshot(),
                                    )
                                    .await
                                    .unwrap_or_else(|_| {
                                        Err(
                                            "the desktop portal did not answer the screenshot request in time"
                                                .to_owned(),
                                        )
                                    });
                                    let _ = reply.send(result);
                                });
                            }
                            Command::Probe { reply } => {
                                tokio::spawn(async move {
                                    let result = portal.probe().await;
                                    let _ = reply.send(result);
                                });
                            }
                            Command::Inject {
                                sent_at,
                                event,
                                cancel,
                                reply,
                            } => {
                                tokio::spawn(async move {
                                    let result = portal.inject(sent_at, event, &cancel).await;
                                    let _ = reply.send(result);
                                });
                            }
                            Command::CloseSession {
                                expected_epoch,
                                reply,
                            } => {
                                tokio::spawn(async move {
                                    let result = portal.close_session(expected_epoch).await;
                                    let _ = reply.send(result);
                                });
                            }
                        }
                    }
                });
            })
            .map_err(|error| format!("the Wayland portal thread could not start: {error}"))?;
        Ok(Self { commands })
    }

    fn probe(&self) -> Result<PortalStatus, String> {
        let (reply, response) = mpsc::channel();
        self.send(Command::Probe { reply })?;
        wait(&response, PROBE_WAIT, "the desktop portal probe timed out")
    }

    fn capture(&self) -> Result<Picture, String> {
        let (reply, response) = mpsc::channel();
        self.send(Command::Capture { reply })?;
        wait(
            &response,
            CAPTURE_WAIT,
            "the desktop portal did not return a screenshot in time",
        )
    }

    fn inject(
        &self,
        event: ControlEvent,
        cancel: &InjectCancel,
    ) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
        let wait = input_wait_for(&event);
        let text = matches!(&event, ControlEvent::Text { .. });
        let (reply, response) = mpsc::channel();
        if let Err(reason) = self.send(Command::Inject {
            sent_at: Instant::now(),
            event,
            cancel: cancel.clone(),
            reply,
        }) {
            return (Err(InjectError::Protected(reason)), None);
        }
        match response.recv_timeout(wait) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => (
                Err(InjectError::Unsupported(if text {
                    "the desktop portal did not finish typing the text in time".to_owned()
                } else {
                    "the desktop portal is waiting for remote-control permission; approve its dialog and try again"
                        .to_owned()
                })),
                None,
            ),
            Err(RecvTimeoutError::Disconnected) => (
                Err(InjectError::Protected(
                    "the Wayland portal bridge stopped".to_owned(),
                )),
                None,
            ),
        }
    }

    fn close_input_session(&self, expected_epoch: Option<u64>) -> Result<CloseOutcome, String> {
        let (reply, response) = mpsc::channel();
        self.send(Command::CloseSession {
            expected_epoch,
            reply,
        })?;
        wait(
            &response,
            CLOSE_WAIT,
            "the desktop portal did not close the remote-control session in time",
        )
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "the Wayland portal bridge stopped".to_owned())
    }
}

fn wait<T>(
    response: &mpsc::Receiver<Result<T, String>>,
    wait: Duration,
    timeout: &str,
) -> Result<T, String> {
    match response.recv_timeout(wait) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(timeout.to_owned()),
        Err(RecvTimeoutError::Disconnected) => Err("the Wayland portal bridge stopped".to_owned()),
    }
}

/// One cached session together with its monotonic epoch.
///
/// Closing by expected epoch lets a timed-out worker that outlived its
/// control period name the session it used and leave a newer session alone.
struct EpochSlot<T> {
    cached: CachedSession<T>,
    epoch: u64,
}

impl<T> Default for EpochSlot<T> {
    fn default() -> Self {
        Self {
            cached: CachedSession::default(),
            epoch: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CloseDecision<T> {
    Close(T),
    Nothing,
    Stale,
}

impl<T: Clone> EpochSlot<T> {
    fn current(&self) -> Option<&T> {
        self.cached.session.as_ref()
    }

    fn epoch(&self) -> Option<u64> {
        self.current().map(|_| self.epoch)
    }

    fn accepts_input(&self) -> bool {
        self.cached.accepts_input()
    }

    fn install(&mut self, session: T, epoch: u64) {
        self.cached.session = Some(session);
        self.cached.closing = false;
        self.epoch = epoch;
    }

    fn begin_close(&mut self, expected_epoch: Option<u64>) -> CloseDecision<T> {
        if let Some(expected) = expected_epoch
            && (self.cached.session.is_none() || self.epoch != expected)
        {
            return CloseDecision::Stale;
        }
        match self.cached.begin_close() {
            Some(session) => CloseDecision::Close(session.clone()),
            None => CloseDecision::Nothing,
        }
    }

    fn close_succeeded(&mut self) {
        self.cached.close_succeeded();
        self.epoch = 0;
    }

    fn close_failed(&mut self) {
        self.cached.close_failed();
    }
}

/// The mutable state the portal runtime tasks share.
#[derive(Default)]
struct PortalState {
    /// The granted remote-control session for the current control period.
    session: EpochSlot<Arc<InputSession>>,
    next_epoch: u64,
    /// Whether one task is waiting for the consent dialog to open a session.
    opening: bool,
    /// Incremented by every close request that applies to the current state;
    /// an open that started before a close discards the session it obtains.
    close_requests: u64,
    /// When the cached input session became usable.
    ready_at: Option<Instant>,
    /// Until when input waits before asking the portal for a session again.
    retry_after: Option<Instant>,
}

impl PortalState {
    /// Starts one consent-dialog request and returns the close token it must
    /// still match when the request answers.
    fn begin_open(&mut self) -> u64 {
        self.opening = true;
        self.close_requests
    }

    /// Whether an open that started with `token` still owns the cache.
    fn open_is_current(&self, token: u64) -> bool {
        self.close_requests == token
            && self.session.current().is_none()
            && self.session.accepts_input()
    }

    /// Applies one close request to the cache.
    fn begin_close(&mut self, expected_epoch: Option<u64>) -> CloseDecision<Arc<InputSession>> {
        let matches = match expected_epoch {
            Some(expected) => self.session.epoch() == Some(expected),
            None => true,
        };
        if !matches {
            return CloseDecision::Stale;
        }
        self.close_requests = self.close_requests.wrapping_add(1);
        let decision = self.session.begin_close(expected_epoch);
        if matches!(decision, CloseDecision::Nothing) {
            self.session.close_succeeded();
            self.ready_at = None;
            self.retry_after = None;
        }
        decision
    }
}

/// The bridge thread's portal state and independent operation locks.
#[derive(Default)]
struct Portal {
    state: tokio::sync::Mutex<PortalState>,
    screenshot: tokio::sync::Mutex<Option<ScreenshotProxy>>,
    probe: tokio::sync::Mutex<Option<PortalStatus>>,
    /// Serializes input events, never a close or a capture.
    inject_order: tokio::sync::Mutex<()>,
    /// Serializes close attempts on the cached session.
    close_lock: tokio::sync::Mutex<()>,
}

impl Portal {
    async fn probe(&self) -> Result<PortalStatus, String> {
        let mut cached = self.probe.lock().await;
        if let Some(status) = *cached {
            return Ok(status);
        }
        let status = match tokio::time::timeout(PROBE_TIMEOUT, probe_portals()).await {
            Ok(Ok(status)) => status,
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                return Err(
                    "the desktop portal did not answer the availability probe in time".to_owned(),
                );
            }
        };
        *cached = Some(status);
        Ok(status)
    }

    async fn capture_screenshot(&self) -> Result<Picture, String> {
        let mut screenshot = self.screenshot.lock().await;
        if screenshot.is_none() {
            *screenshot = Some(ScreenshotProxy::new().await.map_err(portal)?);
        }
        let request = screenshot
            .as_ref()
            .expect("a screenshot proxy exists")
            .screenshot(None, ScreenshotOptions::default().set_interactive(false))
            .await;
        let result = request
            .map_err(portal)
            .and_then(|request| request.response().map_err(portal))
            .and_then(|response| {
                let path = file_path(response.uri().as_str())?;
                let bytes = read_screenshot(&path)?;
                // The portal allocates one file for every request, and a
                // capture loop would otherwise leave one screenshot per frame
                // behind. The bytes are already read.
                let _ = std::fs::remove_file(&path);
                decode_screenshot(&bytes)
            });
        match result {
            Ok(picture) => {
                let shape = CaptureShape {
                    display: (picture.display_width, picture.display_height),
                    frame: (picture.width, picture.height),
                };
                super::note_capture_shape(shape);
                let size = {
                    let state = self.state.lock().await;
                    state.session.current().map(|session| session.size)
                };
                if let Some(size) = size
                    && let Some(error) = capture_shape_error(shape.display, size)
                {
                    return Err(error);
                }
                Ok(picture)
            }
            Err(error) => {
                // The proxy may name a portal that went away; the next frame
                // asks for a fresh one instead of keeping a stale connection.
                *screenshot = None;
                Err(error)
            }
        }
    }

    async fn close_session(&self, expected_epoch: Option<u64>) -> Result<CloseOutcome, String> {
        let _close = self.close_lock.lock().await;
        let decision = self.state.lock().await.begin_close(expected_epoch);
        let session = match decision {
            CloseDecision::Close(session) => session,
            CloseDecision::Nothing => return Ok(CloseOutcome::NothingOpen),
            CloseDecision::Stale => return Ok(CloseOutcome::Stale),
        };
        session.closed.store(true, Ordering::SeqCst);
        let outcome = tokio::time::timeout(NOTIFY_TIMEOUT, session.session.close()).await;
        let mut state = self.state.lock().await;
        state.ready_at = None;
        state.retry_after = None;
        match outcome {
            Ok(Ok(())) => {
                if state.session.epoch() == Some(session.epoch) {
                    state.session.close_succeeded();
                }
                Ok(CloseOutcome::Closed)
            }
            Ok(Err(error)) => {
                // The portal still owns the grant: retain the session and
                // refuse new input until a later close succeeds.
                if state.session.epoch() == Some(session.epoch) {
                    state.session.close_failed();
                }
                Err(portal(error))
            }
            Err(_) => {
                if state.session.epoch() == Some(session.epoch) {
                    state.session.close_failed();
                }
                Err(
                    "the desktop portal did not close the remote-control session in time"
                        .to_owned(),
                )
            }
        }
    }

    async fn inject(
        self: &Arc<Self>,
        sent_at: Instant,
        event: ControlEvent,
        cancel: &InjectCancel,
    ) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
        if cancel.is_cancelled() {
            return (Ok(InjectOutcome::Cancelled), None);
        }
        let _order = self.inject_order.lock().await;
        if cancel.is_cancelled() {
            return (Ok(InjectOutcome::Cancelled), None);
        }
        let synthetic_release = is_synthetic_release(&event);
        let session = {
            let mut state = self.state.lock().await;
            if !state.session.accepts_input() {
                let epoch = state.session.epoch();
                if synthetic_release {
                    return (Ok(InjectOutcome::Applied), epoch);
                }
                return (
                    Err(InjectError::Protected(
                        "the desktop portal's remote-control session is closing; wait for it to close before controlling again"
                            .to_owned(),
                    )),
                    epoch,
                );
            }
            if let Some(session) = state.session.current() {
                if state.ready_at.is_some_and(|ready| sent_at < ready) {
                    return (
                        Err(InjectError::Unsupported(
                            "the desktop portal's remote-control session was still starting; repeat the input"
                                .to_owned(),
                        )),
                        state.session.epoch(),
                    );
                }
                Some(Arc::clone(session))
            } else {
                if synthetic_release {
                    // A release must never open a consent dialog: a session
                    // that is not open holds no virtual keys, and a closed
                    // session was already released by the compositor.
                    return (Ok(InjectOutcome::Applied), None);
                }
                if state.opening {
                    return (
                        Err(InjectError::Unsupported(
                            "the desktop portal's remote-control session is still being requested; approve its dialog and try again"
                                .to_owned(),
                        )),
                        None,
                    );
                }
                // Do not reopen the consent dialog on every pointer move after
                // it was refused or did not answer.
                if state.retry_after.is_some_and(|retry| sent_at < retry) {
                    return (
                        Err(InjectError::Unsupported(
                            "the desktop portal's remote-control session is not available yet; approve its dialog and try again"
                                .to_owned(),
                        )),
                        None,
                    );
                }
                let close_token = state.begin_open();
                drop(state);
                let started = tokio::time::timeout(SESSION_TIMEOUT, open_input_session()).await;
                let mut state = self.state.lock().await;
                state.opening = false;
                match started {
                    Ok(Ok(mut new_session)) => {
                        if !state.open_is_current(close_token) {
                            // A close arrived while the consent dialog was
                            // pending, or another session appeared: never keep
                            // a grant nobody asked for.
                            state.retry_after = None;
                            drop(state);
                            let closed =
                                tokio::time::timeout(NOTIFY_TIMEOUT, new_session.session.close())
                                    .await;
                            if !matches!(closed, Ok(Ok(()))) {
                                // The grant could not be confirmed closed: keep
                                // the session in its closing state so a later
                                // close request retries it instead of leaking
                                // the portal grant.
                                let mut state = self.state.lock().await;
                                if state.session.current().is_none()
                                    && state.session.accepts_input()
                                {
                                    state.next_epoch = state.next_epoch.wrapping_add(1).max(1);
                                    let epoch = state.next_epoch;
                                    new_session.epoch = epoch;
                                    state.session.install(Arc::new(new_session), epoch);
                                    state.session.close_failed();
                                    state.ready_at = None;
                                    state.retry_after = None;
                                }
                            }
                            return (
                                Err(InjectError::Unsupported(
                                    "the desktop portal's remote-control session was closed while it was starting"
                                        .to_owned(),
                                )),
                                None,
                            );
                        }
                        state.next_epoch = state.next_epoch.wrapping_add(1).max(1);
                        let epoch = state.next_epoch;
                        new_session.epoch = epoch;
                        state.session.install(Arc::new(new_session), epoch);
                        state.ready_at = Some(Instant::now());
                        state.retry_after = None;
                        drop(state);
                        // The event that opened the dialog is not replayed:
                        // the viewer repeats it once permission is granted.
                        return (
                            Err(InjectError::Unsupported(
                                "the desktop portal's remote-control session was started; repeat the input"
                                    .to_owned(),
                            )),
                            Some(epoch),
                        );
                    }
                    Ok(Err(error)) => {
                        state.retry_after = Some(Instant::now() + INIT_RETRY);
                        return (
                            Err(InjectError::Unsupported(format!(
                                "the desktop portal's remote-control session is unavailable: {error}"
                            ))),
                            None,
                        );
                    }
                    Err(_) => {
                        state.retry_after = Some(Instant::now() + INIT_RETRY);
                        return (
                            Err(InjectError::Unsupported(
                                "the desktop portal did not answer the remote-control request in time"
                                    .to_owned(),
                            )),
                            None,
                        );
                    }
                }
            }
        };
        let Some(session) = session else {
            return (Ok(InjectOutcome::Cancelled), None);
        };
        let epoch = session.epoch;
        let shape = capture_shape();
        if let Some(shape) = shape
            && matches!(
                &event,
                ControlEvent::Pointer { .. }
                    | ControlEvent::Button { .. }
                    | ControlEvent::Wheel { .. }
            )
            && let Some(error) = capture_shape_error(shape.display, session.size)
        {
            return (Err(InjectError::Protected(error)), Some(epoch));
        }
        if matches!(&event, ControlEvent::Pointer { .. }) && shape.is_none() {
            return (
                Err(InjectError::Protected(
                    "the Local screen capture shape is not known yet; pointer coordinates cannot be mapped safely"
                        .to_owned(),
                )),
                Some(epoch),
            );
        }
        let outcome = send_event(&session, event, shape, cancel).await;
        let result = match outcome {
            Ok(outcome) => Ok(outcome),
            Err(EventFailure::Refused(reason)) => Err(InjectError::Unsupported(reason)),
            // A screenshot/stream shape mismatch is not one bad event: every
            // pointer coordinate would land at a scaled position.
            Err(EventFailure::Protected(reason)) => Err(InjectError::Protected(reason)),
            Err(EventFailure::Portal(reason)) => {
                let mut state = self.state.lock().await;
                if state.session.epoch() == Some(epoch) && state.session.current().is_some() {
                    // A refused event may mean the portal closed the session.
                    // Keep it in the closing state so no replacement opens
                    // before the old grant is closed; a later close retries.
                    state.session.close_failed();
                }
                state.ready_at = None;
                state.retry_after = None;
                Err(InjectError::Unsupported(reason))
            }
        };
        (result, Some(epoch))
    }
}

/// One granted remote-control session and the ScreenCast stream it coordinates
/// absolute pointer motion in.
struct InputSession {
    remote_desktop: RemoteDesktop,
    session: Session<RemoteDesktop>,
    stream: u32,
    size: (u32, u32),
    /// Monotonic identity of this granted session; a close names the epoch it
    /// intends to close so a stale worker cannot close a newer session.
    epoch: u64,
    /// Set when a close starts, so a long text loop stops before its next
    /// character even while the close call is in flight.
    closed: AtomicBool,
}

impl InputSession {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

/// One cached portal session and whether its close is pending.
///
/// A failed or timed-out close retains the session instead of dropping it:
/// the portal may still hold the grant, so new input is refused
/// ([`accepts_input`](Self::accepts_input)) and the next close retries it.
struct CachedSession<T> {
    session: Option<T>,
    closing: bool,
}

impl<T> Default for CachedSession<T> {
    fn default() -> Self {
        Self {
            session: None,
            closing: false,
        }
    }
}

impl<T> CachedSession<T> {
    /// Begins a close attempt, marking the session closing while it is tried.
    fn begin_close(&mut self) -> Option<&T> {
        if self.session.is_none() {
            self.closing = false;
            return None;
        }
        self.closing = true;
        self.session.as_ref()
    }

    /// The portal confirmed the session is closed.
    fn close_succeeded(&mut self) {
        self.session = None;
        self.closing = false;
    }

    /// The close failed or timed out: retain the session and keep it closing.
    fn close_failed(&mut self) {
        self.closing = true;
    }

    /// Whether new input may use the cached session.
    fn accepts_input(&self) -> bool {
        !self.closing
    }
}

async fn open_input_session() -> Result<InputSession, String> {
    let remote_desktop = RemoteDesktop::new().await.map_err(portal)?;
    if remote_desktop.version() < 2 {
        return Err(
            "the desktop portal's RemoteDesktop interface is older than version 2, which keysym input needs"
                .to_owned(),
        );
    }
    let screencast = Screencast::new().await.map_err(portal)?;
    let session = remote_desktop
        .create_session(Default::default())
        .await
        .map_err(portal)?;
    remote_desktop
        .select_devices(
            &session,
            SelectDevicesOptions::default().set_devices(DeviceType::KEYBOARD | DeviceType::POINTER),
        )
        .await
        .map_err(portal)?
        .response()
        .map_err(portal)?;
    screencast
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_sources(SourceType::MONITOR)
                .set_multiple(false)
                .set_cursor_mode(CursorMode::HIDDEN)
                .set_persist_mode(PersistMode::DoNot),
        )
        .await
        .map_err(portal)?
        .response()
        .map_err(portal)?;
    let selected = remote_desktop
        .start(&session, None, StartOptions::default())
        .await
        .map_err(portal)?
        .response()
        .map_err(portal)?;
    let devices = selected.devices();
    if !devices.contains(DeviceType::KEYBOARD) || !devices.contains(DeviceType::POINTER) {
        return Err("the desktop portal did not grant keyboard and pointer access".to_owned());
    }
    let stream = selected.streams().first().ok_or_else(|| {
        "the desktop portal started no screen-cast stream for pointer coordinates".to_owned()
    })?;
    let (stream_width, stream_height) = stream.size().ok_or_else(|| {
        "the desktop portal reported no screen-cast size for pointer coordinates".to_owned()
    })?;
    let width = u32::try_from(stream_width)
        .ok()
        .filter(|width| *width > 0)
        .ok_or_else(|| {
            "the desktop portal reported no screen-cast size for pointer coordinates".to_owned()
        })?;
    let height = u32::try_from(stream_height)
        .ok()
        .filter(|height| *height > 0)
        .ok_or_else(|| {
            "the desktop portal reported no screen-cast size for pointer coordinates".to_owned()
        })?;
    if width.max(height) > u32::from(u16::MAX) {
        return Err(
            "the desktop portal reported a screen-cast size larger than this Computer can map"
                .to_owned(),
        );
    }
    Ok(InputSession {
        remote_desktop,
        session,
        stream: stream.pipe_wire_node_id(),
        size: (width, height),
        epoch: 0,
        closed: AtomicBool::new(false),
    })
}

impl InputSession {
    async fn keysym(&self, keysym: i32, pressed: bool) -> Result<(), String> {
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        notify(self.remote_desktop.notify_keyboard_keysym(
            &self.session,
            keysym,
            state,
            NotifyKeyboardKeysymOptions::default(),
        ))
        .await
    }

    async fn pointer_motion_absolute(&self, x: f64, y: f64) -> Result<(), String> {
        notify(self.remote_desktop.notify_pointer_motion_absolute(
            &self.session,
            self.stream,
            x,
            y,
            NotifyPointerMotionAbsoluteOptions::default(),
        ))
        .await
    }

    async fn pointer_button(&self, button: i32, pressed: bool) -> Result<(), String> {
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        notify(self.remote_desktop.notify_pointer_button(
            &self.session,
            button,
            state,
            NotifyPointerButtonOptions::default(),
        ))
        .await
    }

    async fn pointer_axis_discrete(&self, axis: Axis, steps: i32) -> Result<(), String> {
        notify(self.remote_desktop.notify_pointer_axis_discrete(
            &self.session,
            axis,
            steps,
            NotifyPointerAxisDiscreteOptions::default(),
        ))
        .await
    }
}

async fn notify<T>(future: impl Future<Output = Result<T, ashpd::Error>>) -> Result<T, String> {
    match tokio::time::timeout(NOTIFY_TIMEOUT, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(portal(error)),
        Err(_) => Err("the desktop portal did not answer the input request in time".to_owned()),
    }
}

enum EventFailure {
    /// The event itself is outside what this backend injects.
    Refused(String),
    /// The screenshot and the screen-cast stream no longer describe the same
    /// display shape, so coordinates cannot be mapped safely.
    Protected(String),
    /// The portal refused or failed the call; the session may be gone.
    Portal(String),
}

async fn send_event(
    session: &InputSession,
    event: ControlEvent,
    shape: Option<CaptureShape>,
    cancel: &InjectCancel,
) -> Result<InjectOutcome, EventFailure> {
    let stopped = || cancel.is_cancelled() || session.is_closed();
    if stopped() {
        return Ok(InjectOutcome::Cancelled);
    }
    match event {
        ControlEvent::Pointer { x, y } => {
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            let (x, y) = map_pointer(x, y, session.size, shape).map_err(|error| match error {
                InjectError::Unsupported(reason) => EventFailure::Refused(reason),
                InjectError::Protected(reason) => EventFailure::Protected(reason),
            })?;
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            session
                .pointer_motion_absolute(x, y)
                .await
                .map_err(EventFailure::Portal)
                .map(|()| InjectOutcome::Applied)
        }
        ControlEvent::Button { button, pressed } => {
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            let button = evdev_button(button).map_err(EventFailure::Refused)?;
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            session
                .pointer_button(button, pressed)
                .await
                .map_err(EventFailure::Portal)
                .map(|()| InjectOutcome::Applied)
        }
        ControlEvent::Wheel { delta, dx } => {
            let mut sent = false;
            for (axis, steps) in wheel_axes(delta, dx) {
                if stopped() {
                    return Ok(if sent {
                        InjectOutcome::Applied
                    } else {
                        InjectOutcome::Cancelled
                    });
                }
                session
                    .pointer_axis_discrete(axis, steps)
                    .await
                    .map_err(EventFailure::Portal)?;
                sent = true;
            }
            Ok(if sent || !stopped() {
                InjectOutcome::Applied
            } else {
                InjectOutcome::Cancelled
            })
        }
        ControlEvent::Key { keysym, pressed } => {
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            let keysym = portal_keysym(keysym).map_err(EventFailure::Refused)?;
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            session
                .keysym(keysym, pressed)
                .await
                .map_err(EventFailure::Portal)
                .map(|()| InjectOutcome::Applied)
        }
        ControlEvent::Text { ref text } => {
            // Resolve every character before typing any of them, so text the
            // portal cannot name types nothing.
            let keysyms = text
                .chars()
                .map(|character| portal_keysym(text_keysym_of(character)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(EventFailure::Refused)?;
            let mut sent = 0_usize;
            for keysym in keysyms {
                // Control may end (or the session may close) in the middle of
                // a long submission: never type another character after the
                // viewer no longer holds the screen.
                if stopped() {
                    break;
                }
                let press = session.keysym(keysym, true).await;
                // A failed press still gets a release attempt: a press whose
                // reply was lost must not leave the character held down.
                let release = session.keysym(keysym, false).await;
                if let Err(reason) = press.and(release) {
                    return Err(EventFailure::Portal(reason));
                }
                sent += 1;
                if sent.is_multiple_of(TEXT_YIELD_EVERY) {
                    // Let a queued CloseSession or Capture run between batches
                    // instead of waiting for thousands of characters.
                    tokio::task::yield_now().await;
                }
            }
            Ok(if sent > 0 || !stopped() {
                InjectOutcome::Applied
            } else {
                InjectOutcome::Cancelled
            })
        }
    }
}

/// Checks the portal interfaces the Wayland backend needs.
async fn probe_portals() -> Result<PortalStatus, String> {
    let screenshot = ScreenshotProxy::new().await;
    let remote_desktop = RemoteDesktop::new().await;
    let screencast = Screencast::new().await;
    let screenshot_ok = matches!(&screenshot, Ok(proxy) if proxy.version() >= 1);
    let control_ok =
        matches!((&remote_desktop, &screencast), (Ok(remote), Ok(_)) if remote.version() >= 2);
    if !screenshot_ok && !control_ok {
        let error = match (screenshot, remote_desktop, screencast) {
            (Err(error), ..) => error,
            (_, Err(error), _) => error,
            (_, _, Err(error)) => error,
            _ => {
                return Err(
                    "the desktop portal lacks a Screenshot interface and a keyboard-capable RemoteDesktop interface"
                        .to_owned(),
                );
            }
        };
        return Err(format!("the desktop portal is unavailable: {error}"));
    }
    Ok(PortalStatus {
        screenshot: screenshot_ok,
        control: control_ok,
    })
}

/// Returns the local path named by a portal screenshot `file://` URI.
///
/// Only a local file is accepted; a remote authority, a query, a fragment, or
/// a malformed escape is refused instead of guessed at.
fn file_path(uri: &str) -> Result<PathBuf, String> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| "the desktop portal returned a non-file screenshot URI".to_owned())?;
    let (authority, raw_path) = rest
        .split_once('/')
        .map(|(authority, path)| (authority, format!("/{path}")))
        .ok_or_else(|| "the desktop portal returned a screenshot URI without a path".to_owned())?;
    if !(authority.is_empty() || authority.eq_ignore_ascii_case("localhost")) {
        return Err("the desktop portal returned a screenshot URI on another host".to_owned());
    }
    if raw_path.contains('?') || raw_path.contains('#') {
        return Err(
            "the desktop portal returned a screenshot URI with a query or fragment".to_owned(),
        );
    }
    let path = percent_decode(&raw_path)?;
    if path.contains('\0') {
        return Err("the desktop portal returned a screenshot path with a nul byte".to_owned());
    }
    Ok(PathBuf::from(path))
}

fn percent_decode(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = bytes.get(index + 1).copied().and_then(hex_value);
            let low = bytes.get(index + 2).copied().and_then(hex_value);
            let (Some(high), Some(low)) = (high, low) else {
                return Err(
                    "the desktop portal returned a malformed percent escape in the screenshot URI"
                        .to_owned(),
                );
            };
            decoded.push(high << 4 | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded)
        .map_err(|_| "the desktop portal returned a screenshot URI that is not UTF-8".to_owned())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn read_screenshot(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        format!("the desktop portal's screenshot file could not be read: {error}")
    })?;
    if !metadata.is_file() {
        return Err("the desktop portal's screenshot is not a regular file".to_owned());
    }
    if metadata.len() == 0 || metadata.len() > MAX_SCREENSHOT_BYTES {
        return Err(format!(
            "the desktop portal's screenshot is {} bytes, outside the accepted range",
            metadata.len()
        ));
    }
    std::fs::read(path)
        .map_err(|error| format!("the desktop portal's screenshot file could not be read: {error}"))
}

fn decode_screenshot(bytes: &[u8]) -> Result<Picture, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| {
            format!("the desktop portal's screenshot format could not be read: {error}")
        })?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_IMAGE_EDGE);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|error| {
        format!("the desktop portal's screenshot could not be decoded: {error}")
    })?;
    let (width, height) = (decoded.width(), decoded.height());
    let rgb = decoded.to_rgb8();
    crate::picture::encode_picture(rgb.as_raw(), width, height)
        .map_err(|error| format!("the desktop portal's screenshot could not be encoded: {error}"))
}

/// Maps one point in the viewer's bounded frame to the logical coordinates of
/// the portal's screen-cast stream.
///
/// The viewer sends points in the bounded RFB frame (`shape.frame`) whose
/// pixels were captured from `shape.display`; portal absolute pointer motion
/// is relative to the screen-cast stream's logical size. The display shape is
/// checked against the stream first (a joined multi-monitor capture or another
/// mismatch is refused), the frame shape must be the display's fitted frame,
/// and then the point maps linearly from the real RFB frame into the stream.
/// An unknown capture shape fails closed with [`InjectError::Protected`].
fn map_pointer(
    x: u16,
    y: u16,
    stream: (u32, u32),
    shape: Option<CaptureShape>,
) -> Result<(f64, f64), InjectError> {
    let shape = shape.ok_or_else(|| {
        InjectError::Protected(
            "the Local screen capture shape is not known yet; pointer coordinates cannot be mapped safely"
                .to_owned(),
        )
    })?;
    if let Some(error) = capture_shape_error(shape.display, stream) {
        return Err(InjectError::Protected(error));
    }
    let fitted = crate::picture::fit(shape.display.0, shape.display.1);
    if shape.frame != fitted
        || shape.frame.0 == 0
        || shape.frame.1 == 0
        || shape.frame.0.max(shape.frame.1) > u32::from(u16::MAX)
        || stream.0 == 0
        || stream.1 == 0
        || stream.0.max(stream.1) > u32::from(u16::MAX)
    {
        return Err(InjectError::Protected(format!(
            "the captured RFB frame is {}x{} but the {}x{} display fits {}x{}; pointer coordinates cannot be mapped safely",
            shape.frame.0, shape.frame.1, shape.display.0, shape.display.1, fitted.0, fitted.1
        )));
    }
    let point = (u32::from(x), u32::from(y));
    if point.0 >= shape.frame.0 || point.1 >= shape.frame.1 {
        return Err(InjectError::Unsupported(
            "pointer is outside the captured screen".to_owned(),
        ));
    }
    let (x, y) = crate::picture::map_to_display(point, shape.frame, stream);
    Ok((f64::from(x), f64::from(y)))
}

/// Whether two pixel sizes describe the same display shape, allowing one
/// percent for rounding between a scaled screenshot and logical stream size.
fn same_shape(a: (u32, u32), b: (u32, u32)) -> bool {
    if a.0 == 0 || a.1 == 0 || b.0 == 0 || b.1 == 0 {
        return false;
    }
    let lhs = u64::from(a.0) * u64::from(b.1);
    let rhs = u64::from(b.0) * u64::from(a.1);
    lhs.abs_diff(rhs) * 100 <= lhs.max(rhs)
}

/// Returns the refusal for a screenshot and stream that do not describe the
/// same display shape.
fn capture_shape_error(capture: (u32, u32), stream: (u32, u32)) -> Option<String> {
    if same_shape(capture, stream) {
        return None;
    }
    Some(format!(
        "the Local screen capture is {}x{} but the screen-cast stream is {}x{}; coordinates cannot be mapped safely across different display shapes (multi-monitor capture is not supported)",
        capture.0, capture.1, stream.0, stream.1
    ))
}

/// The portal's keyboard symbol for one keysym, as its signed argument.
fn portal_keysym(keysym: u32) -> Result<i32, String> {
    if keysym == 0 {
        return Err("the key names no keysym".to_owned());
    }
    i32::try_from(keysym).map_err(|_| "the keysym is outside the portal's range".to_owned())
}

/// The Evdev button code for one viewer pointer button.
fn evdev_button(button: u8) -> Result<i32, String> {
    match button {
        1 => Ok(0x110),
        2 => Ok(0x112),
        3 => Ok(0x111),
        _ => Err(
            "only pointer buttons 1 through 3 are supported; use Wheel for scrolling".to_owned(),
        ),
    }
}

/// The portal's discrete wheel calls for one viewer wheel event.
///
/// The viewer's delta is negative up and positive down, matching the portal's
/// vertical steps (negative is up); horizontal steps are negative left and
/// positive right, matching the viewer's `dx`. Each axis is capped at ten
/// steps and an unused axis is not sent, because some backends reject zero
/// steps.
fn wheel_axes(delta: i32, dx: i32) -> Vec<(Axis, i32)> {
    let mut axes = Vec::with_capacity(2);
    if delta != 0 {
        axes.push((Axis::Vertical, delta.clamp(-10, 10)));
    }
    if dx != 0 {
        axes.push((Axis::Horizontal, dx.clamp(-10, 10)));
    }
    axes
}

fn portal(error: ashpd::Error) -> String {
    format!("the desktop portal request failed: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_is_chosen_from_the_session_or_an_explicit_backend() {
        assert!(selected(Some("wayland-0"), None, None));
        assert!(selected(None, Some("wayland"), None));
        assert!(selected(Some(""), Some("wayland"), None));
        assert!(!selected(None, Some("x11"), None));
        assert!(!selected(Some(""), None, None));
        assert!(!selected(None, None, None));
        assert!(!selected(Some("wayland-0"), None, Some("x11")));
        assert!(selected(None, Some("x11"), Some("wayland")));
        assert!(selected(Some("wayland-0"), None, Some(" Wayland ")));
        assert!(selected(Some("wayland-0"), None, Some("something-else")));
    }

    #[test]
    fn a_hidpi_screen_maps_every_frame_corner_and_center_one_to_one() {
        // 200% scale: 1920x1080 physical display, 1280x720 RFB frame, and
        // 960x540 logical screen-cast stream.
        let shape = Some(CaptureShape {
            display: (1920, 1080),
            frame: (1280, 720),
        });
        for ((x, y), expected) in [
            ((0, 0), (0.0, 0.0)),
            ((1279, 0), (959.0, 0.0)),
            ((0, 719), (0.0, 539.0)),
            ((1279, 719), (959.0, 539.0)),
            ((640, 360), (480.0, 270.0)),
        ] {
            assert_eq!(
                map_pointer(x, y, (960, 540), shape),
                Ok(expected),
                "frame point ({x}, {y})"
            );
        }
        assert_eq!(
            map_pointer(1280, 720, (960, 540), shape),
            Err(InjectError::Unsupported(
                "pointer is outside the captured screen".to_owned()
            )),
            "a point outside the RFB frame is one refused event, not a broken route"
        );
        assert!(map_pointer(640, 721, (960, 540), shape).is_err());
    }

    #[test]
    fn a_screenshot_whose_shape_differs_from_the_stream_refuses_coordinates() {
        // Two 1920x1080 monitors joined into one 3840x1080 screenshot do not
        // describe the single-monitor stream pointer motion is relative to.
        let joined = Some(CaptureShape {
            display: (3840, 1080),
            frame: crate::picture::fit(3840, 1080),
        });
        let error = map_pointer(640, 360, (1920, 1080), joined).unwrap_err();
        assert!(matches!(error, InjectError::Protected(_)), "{error}");
        assert!(error.message().contains("multi-monitor"), "{error}");
        // An unknown capture shape fails closed instead of bypassing the check.
        let unknown = map_pointer(640, 360, (1920, 1080), None).unwrap_err();
        assert!(matches!(unknown, InjectError::Protected(_)), "{unknown}");
        assert!(unknown.message().contains("capture shape"), "{unknown}");
        // A frame shape that is not the display's fitted frame is refused too.
        let wrong_frame = Some(CaptureShape {
            display: (1920, 1080),
            frame: (960, 540),
        });
        let error = map_pointer(640, 360, (960, 540), wrong_frame).unwrap_err();
        assert!(matches!(error, InjectError::Protected(_)), "{error}");
        assert!(capture_shape_error((3840, 1080), (1920, 1080)).is_some());
        assert!(capture_shape_error((3840, 2160), (1920, 1080)).is_none());
        assert!(capture_shape_error((1366, 768), (1366, 768)).is_none());
        assert!(capture_shape_error((0, 1080), (1920, 1080)).is_some());
    }

    #[test]
    fn wayland_control_is_read_only_until_the_owner_opts_in() {
        assert!(!enabled(None));
        assert!(!enabled(Some("")));
        assert!(!enabled(Some("0")));
        assert!(!enabled(Some("yes")));
        assert!(enabled(Some("1")));
        assert!(enabled(Some(" TRUE ")));
    }

    #[test]
    fn submitted_text_names_return_tab_and_unicode_keysyms() {
        let keysyms: Vec<i32> = "a\n\t世"
            .chars()
            .map(|character| portal_keysym(text_keysym_of(character)).unwrap())
            .collect();
        assert_eq!(keysyms, vec![0x61, 0xff0d, 0xff09, 0x0100_4e16]);
    }

    #[test]
    fn pointer_buttons_map_to_evdev_codes_and_others_are_refused() {
        assert_eq!(evdev_button(1), Ok(0x110));
        assert_eq!(evdev_button(2), Ok(0x112));
        assert_eq!(evdev_button(3), Ok(0x111));
        assert!(evdev_button(0).is_err());
        assert!(evdev_button(4).is_err());
    }

    #[test]
    fn wheel_axes_keep_direction_cap_steps_and_skip_zero_axes() {
        assert_eq!(
            wheel_axes(-12, 3),
            vec![(Axis::Vertical, -10), (Axis::Horizontal, 3)]
        );
        assert_eq!(
            wheel_axes(2, -15),
            vec![(Axis::Vertical, 2), (Axis::Horizontal, -10)]
        );
        assert_eq!(wheel_axes(0, -2), vec![(Axis::Horizontal, -2)]);
        assert!(wheel_axes(0, 0).is_empty());
    }

    #[test]
    fn only_local_file_uris_are_accepted_for_screenshots() {
        assert_eq!(
            file_path("file:///tmp/Screenshot%20from%202026-01-01.png").unwrap(),
            PathBuf::from("/tmp/Screenshot from 2026-01-01.png")
        );
        assert_eq!(
            file_path("file://localhost/tmp/a%2Eb.png").unwrap(),
            PathBuf::from("/tmp/a.b.png")
        );
        assert_eq!(
            file_path("file:///tmp/%E4%B8%96.png").unwrap(),
            PathBuf::from("/tmp/世.png")
        );
        assert!(file_path("https://example.com/a.png").is_err());
        assert!(file_path("file://remote/tmp/a.png").is_err());
        assert!(file_path("file:///tmp/a.png?size=1").is_err());
        assert!(file_path("file:///tmp/a.png#fragment").is_err());
        assert!(file_path("file:///tmp/bad%2.png").is_err());
        assert!(file_path("file:///tmp/%FF.png").is_err());
        assert!(file_path("file:///tmp/a%00.png").is_err());
        assert!(file_path("file://").is_err());
    }

    #[test]
    fn a_portal_screenshot_becomes_a_bounded_picture_with_display_dimensions() {
        use image::ImageEncoder as _;

        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
                2,
                2,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        let picture = decode_screenshot(&png).unwrap();
        assert_eq!((picture.width, picture.height), (2, 2));
        assert_eq!((picture.display_width, picture.display_height), (2, 2));
        assert_eq!(picture.media_type, crate::picture::MEDIA_TYPE);
        assert!(decode_screenshot(b"not an image").is_err());
    }

    #[test]
    fn unsupported_events_are_refused_before_a_portal_is_opened() {
        let button = validate_event(&ControlEvent::Button {
            button: 9,
            pressed: true,
        })
        .unwrap_err();
        assert!(matches!(button, InjectError::Unsupported(_)), "{button}");
        assert!(button.message().contains("buttons 1 through 3"));
        let key = validate_event(&ControlEvent::Key {
            keysym: 0,
            pressed: true,
        })
        .unwrap_err();
        assert!(matches!(key, InjectError::Unsupported(_)), "{key}");
        let text = validate_event(&ControlEvent::Text {
            text: "\0".to_owned(),
        })
        .unwrap_err();
        assert!(matches!(text, InjectError::Unsupported(_)), "{text}");
    }

    #[test]
    fn closing_without_an_open_session_is_a_no_op() {
        assert_eq!(
            close_input_session(None),
            Ok(CloseOutcome::NothingOpen),
            "a process with no session closes nothing and does not open the portal"
        );
    }

    #[test]
    fn a_failed_close_keeps_the_session_and_refuses_reuse_until_retry_succeeds() {
        let mut cached = CachedSession::<u8>::default();
        assert!(!cached.closing);
        assert!(cached.accepts_input());
        cached.session = Some(7);

        // The first close times out: the session stays cached and closing,
        // and no input may use it.
        assert!(cached.begin_close().is_some());
        assert!(!cached.accepts_input());
        cached.close_failed();
        assert_eq!(cached.session, Some(7), "the session is retained");
        assert!(cached.closing, "the failed close stays pending");
        assert!(
            !cached.accepts_input(),
            "a pending close refuses new input and a replacement session"
        );

        // A later close retries the same session and succeeds.
        assert_eq!(cached.begin_close(), Some(&7));
        cached.close_succeeded();
        assert!(cached.session.is_none());
        assert!(!cached.closing);
        assert!(cached.accepts_input());
        assert!(cached.begin_close().is_none());
        assert!(!cached.closing);
    }

    #[tokio::test]
    async fn a_pending_close_refuses_new_input_without_touching_the_portal() {
        let portal = Arc::new(Portal::default());
        portal.state.lock().await.session.cached.closing = true;
        let (error, epoch) = portal
            .inject(
                Instant::now(),
                ControlEvent::Pointer { x: 1, y: 1 },
                &InjectCancel::new(),
            )
            .await;
        assert_eq!(epoch, None);
        let error = error.unwrap_err();
        assert!(matches!(error, InjectError::Protected(_)), "{error}");
        assert!(error.message().contains("closing"), "{error}");
    }

    #[tokio::test]
    async fn a_synthetic_release_never_opens_the_portal_session() {
        let portal = Arc::new(Portal::default());
        let now = Instant::now();
        for event in [
            ControlEvent::Key {
                keysym: 0xffe1,
                pressed: false,
            },
            ControlEvent::Button {
                button: 1,
                pressed: false,
            },
        ] {
            let (result, epoch) = portal.inject(now, event, &InjectCancel::new()).await;
            assert_eq!(result, Ok(InjectOutcome::Applied));
            assert_eq!(epoch, None);
        }
        let state = portal.state.lock().await;
        assert!(state.session.current().is_none(), "no session was opened");
        assert!(!state.opening, "no consent dialog was requested");
        assert!(state.retry_after.is_none(), "no portal call was attempted");
        assert_eq!(state.close_requests, 0);
    }

    #[test]
    fn a_stale_epoch_close_leaves_a_newer_session_alone() {
        let mut slot = EpochSlot::<u64>::default();
        slot.install(11, 1);
        assert_eq!(slot.begin_close(Some(1)), CloseDecision::Close(11));
        slot.close_failed();
        assert!(!slot.accepts_input());
        slot.close_succeeded();
        assert_eq!(slot.epoch(), None);

        // A reconnected channel opens epoch 2; a timed-out old worker still
        // naming epoch 1 must not close it.
        slot.install(22, 2);
        assert_eq!(slot.begin_close(Some(1)), CloseDecision::Stale);
        assert_eq!(slot.current(), Some(&22), "the new session is untouched");
        assert!(slot.accepts_input(), "the new session still takes input");
        assert_eq!(slot.begin_close(Some(2)), CloseDecision::Close(22));
        slot.close_succeeded();
        assert_eq!(slot.epoch(), None);
        assert_eq!(
            slot.begin_close(Some(2)),
            CloseDecision::Stale,
            "closing a session that already closed changes nothing"
        );
    }

    #[test]
    fn a_close_during_an_open_marks_the_pending_session_stale() {
        let mut state = PortalState::default();
        let close_token = state.begin_open();
        assert!(state.open_is_current(close_token));
        assert!(matches!(state.begin_close(None), CloseDecision::Nothing));
        assert!(
            !state.open_is_current(close_token),
            "the open task sees a close arrived while it waited for consent"
        );

        // A stale epoch close is a no-op and does not invalidate this open.
        let mut state = PortalState::default();
        let close_token = state.begin_open();
        assert!(matches!(state.begin_close(Some(9)), CloseDecision::Stale));
        assert!(state.open_is_current(close_token));
    }

    #[test]
    fn long_text_waits_longer_than_a_single_event_for_its_portal_replies() {
        let pointer = input_wait_for(&ControlEvent::Pointer { x: 1, y: 1 });
        assert_eq!(pointer, INPUT_WAIT);
        let text = input_wait_for(&ControlEvent::Text {
            text: "a".repeat(2_000),
        });
        assert!(
            text >= INPUT_WAIT + Duration::from_secs(10),
            "2000 characters get their own typing budget: {text:?}"
        );
    }

    #[tokio::test]
    async fn a_cancelled_event_never_touches_the_portal() {
        let cancel = InjectCancel::new();
        cancel.cancel();
        assert_eq!(
            inject(ControlEvent::Pointer { x: 4, y: 4 }, &cancel),
            Ok(InjectOutcome::Cancelled),
            "a cancelled event returns before opening a session or reading policy"
        );
        assert!(
            BRIDGE.get().is_none(),
            "a cancelled event does not start the portal bridge"
        );
    }

    #[test]
    fn a_missing_portal_is_reported_without_panicking() {
        const HELPER: &str = "NEHA_TEST_WAYLAND_MISSING_PORTAL";
        if std::env::var_os(HELPER).is_none() {
            // A child process points the session bus at a socket that does not
            // exist, so this test cannot accidentally reach the developer's
            // own portal.
            let output = std::process::Command::new(
                std::env::current_exe().expect("the test binary is available"),
            )
            .args([
                "--exact",
                "screen_backend::wayland::tests::a_missing_portal_is_reported_without_panicking",
                "--nocapture",
            ])
            .env(HELPER, "1")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent/neha-wayland-portal-test-bus",
            )
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_RUNTIME_DIR")
            .output()
            .expect("the helper child runs");
            assert!(
                output.status.success(),
                "the helper failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "the helper did not run its check: {}",
                String::from_utf8_lossy(&output.stdout)
            );
        } else {
            let probe = probe().unwrap_err();
            assert!(probe.contains("desktop portal"), "{probe}");
            let capture = capture().unwrap_err();
            assert!(capture.contains("desktop portal"), "{capture}");
        }
    }
}
