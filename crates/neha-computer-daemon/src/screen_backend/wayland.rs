//! The Wayland Local screen through the desktop portal.
//!
//! Wayland gives an ordinary application no screen-wide capture or global
//! input injection API. Both go through the desktop portal
//! (`org.freedesktop.portal.Desktop`): `Screenshot` returns one screenshot file
//! per request, and `RemoteDesktop` injects keyboard and pointer events into a
//! session shared with `ScreenCast`.
//!
//! Capture prefers frames from an on-demand PipeWire `ScreenCast` stream and
//! falls back to one-shot `Screenshot` requests when the PipeWire client
//! library, the stream, or its first frame is unavailable. The PipeWire
//! library is opened at run time, so a build without it still starts and
//! serves. Every frame, whether a stream buffer or a screenshot file, is
//! decoded and re-encoded as a [`crate::Picture`]. The ScreenCast stream also
//! supplies the stream id and logical size that absolute portal pointer
//! coordinates are relative to.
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
//! Capture and control are separate portal grants. Capture opens its own
//! `ScreenCast` (or `Screenshot`) request, while control opens a
//! `RemoteDesktop` session with its own `ScreenCast` stream for pointer
//! coordinates. The portal may let the user choose a different monitor in
//! each grant, so the two shapes are only checked against each other; equal
//! sizes do not prove both grants name the same physical display. A shape
//! mismatch, such as a screenshot of a joined multi-monitor desktop against a
//! single-monitor stream, is refused instead of clicking at a scaled
//! coordinate.
//!
//! The capture stream is opened only when a frame is needed, is closed after a
//! short idle period so the portal's recording indicator does not stay on,
//! and never renegotiates its live format (xdg-desktop-portal-wlr aborts the
//! session when it does). `NEHA_WAYLAND_CAPTURE=screenshot` selects the
//! one-shot screenshot path explicitly; every other value keeps PipeWire as
//! the preferred path with automatic fallback. The setting never changes the
//! Wayland input policy: control stays read-only unless
//! `NEHA_WAYLAND_UNFENCED_CONTROL=1` opts in.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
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

use crate::screen_backend::wayland_capture::{self, CaptureMode};
use crate::screen_backend::wayland_capture_stream::{self, CaptureStreams};
use crate::screen_backend::wayland_pipewire;
use crate::screen_backend::{
    CaptureShape, InjectCancel, InjectError, InjectOutcome, wayland_capture_shape,
};
use crate::screen_driver::text_keysym_of;
use neha_computer::channel::ControlEvent;

/// How long the bridge waits for one portal screenshot before reporting it.
///
/// The capture child's frame request times out after five seconds; this leaves
/// it time to report the portal error through the frame pipe.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a caller waits for a screenshot, including reply delivery.
const CAPTURE_WAIT: Duration = Duration::from_millis(4_500);
/// How long one capture waits for a PipeWire screen-cast frame before falling
/// back to a portal screenshot.
///
/// The bridge's four-second portal timeout and the capture child's five-second
/// frame request both leave room for that screenshot and its reply.
const CAPTURE_STREAM_WAIT: Duration = Duration::from_secs(2);
/// How long the portal interfaces may take to answer the availability probe.
///
/// The daemon abandons its `probe-screen` child after two seconds, so the
/// bridge and its caller stay inside that bound while leaving the session bus
/// time to activate the portal on a cold session.
const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
/// How long a caller waits for the availability probe.
const PROBE_WAIT: Duration = Duration::from_millis(1_700);
/// How long a caller waits for one input event, including a pending consent
/// dialog. A timeout cancels only the abandoned event's delivery: the bridge
/// stops waiting, but a later authorization is retained so the viewer can
/// retry without seeing the consent dialog again.
const INPUT_WAIT: Duration = Duration::from_secs(10);
/// Allow time for a person to approve viewing or control independently of
/// the shorter deadlines for individual frames and input events.
pub(super) const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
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
/// How often an input wait checks the caller's cancellation token.
const INJECT_POLL: Duration = Duration::from_millis(10);
/// How many characters one text task types before yielding to portal capture
/// and session-close tasks.
const TEXT_YIELD_EVERY: usize = 16;
/// Modifier keysyms a viewer can hold down while a text submission arrives.
///
/// Shift, Control, Meta, Alt, and Super on either side. A literal text
/// submission puts every held modifier up first so it cannot become a
/// shortcut or a shifted character, and restores them when it finishes
/// normally.
const MODIFIER_KEYSYMS: [u32; 10] = [
    0xffe1, 0xffe2, 0xffe3, 0xffe4, 0xffe7, 0xffe8, 0xffe9, 0xffea, 0xffeb, 0xffec,
];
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

/// Captures one screen frame as a bounded picture.
///
/// `NEHA_WAYLAND_CAPTURE` selects the capture path: `screenshot` uses the
/// portal's one-shot screenshot, every other value (or none) prefers a
/// PipeWire `ScreenCast` stream and falls back to a screenshot whenever a
/// frame or the stream is unavailable.
pub(crate) fn capture() -> Result<neha_computer::picture::CapturedPicture, String> {
    bridge()?.capture(capture_preference())
}

fn capture_preference() -> CaptureMode {
    wayland_capture::capture_mode(std::env::var("NEHA_WAYLAND_CAPTURE").ok().as_deref())
}

/// Checks that the portal can provide screen frames.
///
/// A portal that exposes only `ScreenCast` still captures through PipeWire
/// when its client library is available; the one-shot `Screenshot` interface
/// is the fallback, not the only capture grant.
pub(crate) fn probe() -> Result<(), String> {
    let status = bridge()?.probe()?;
    if capture_preference() == CaptureMode::Screenshot && !status.screenshot {
        return Err("the desktop portal's Screenshot interface is unavailable".to_owned());
    }
    let pipewire_ready =
        !status.screenshot && status.screencast && wayland_pipewire::library_ready();
    match capture_support_error(status, pipewire_ready) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Returns why a portal cannot provide screen frames, if it cannot.
fn capture_support_error(status: PortalStatus, pipewire_ready: bool) -> Option<String> {
    if status.screenshot || (status.screencast && pipewire_ready) {
        return None;
    }
    if status.screencast {
        Some(
            "the desktop portal has no Screenshot interface and the PipeWire client library is unavailable"
                .to_owned(),
        )
    } else {
        Some("the desktop portal has neither a Screenshot nor a ScreenCast interface".to_owned())
    }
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
    owner: u64,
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
    let (result, epoch) = bridge.inject(event, cancel, owner);
    if let Some(epoch) = epoch {
        record_last_inject_epoch(epoch);
    }
    result
}

/// Closes the cached portal remote-control session and forgets it.
///
/// `owner` is the input channel's stable identity. A close from an owner
/// closes that owner's cached session (regardless of a stale caller epoch),
/// invalidates that owner's pending consent request, and retries a session
/// already in its closing state. A stale owner cannot close a newer owner's
/// session or cancel its pending open. `owner == 0` is the unscoped legacy
/// form, where `expected_epoch` still selects the cached session by epoch.
///
/// Returns whether a session was actually closed, so the caller knows the
/// compositor released that session's virtual keys.
///
/// A process that never opened the portal has nothing to close and does not
/// start the bridge thread.
pub(crate) fn close_input_session(
    owner: u64,
    expected_epoch: Option<u64>,
) -> Result<CloseOutcome, String> {
    let Some(bridge) = BRIDGE.get() else {
        return Ok(CloseOutcome::NothingOpen);
    };
    match bridge {
        Ok(bridge) => bridge.close_input_session(owner, expected_epoch),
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
    screencast: bool,
    control: bool,
}

enum Command {
    Capture {
        preference: CaptureMode,
        reply: Sender<Result<neha_computer::picture::CapturedPicture, String>>,
    },
    Probe {
        reply: Sender<Result<PortalStatus, String>>,
    },
    Inject {
        owner: u64,
        sent_at: Instant,
        event: ControlEvent,
        /// Cancelled when control ends or the owner closes; an authorization
        /// approved after that is discarded instead of retained.
        session_cancel: InjectCancel,
        /// Cancelled when the caller stops waiting, including a timeout; the
        /// abandoned event is not delivered, but the session grant stays.
        call_cancel: InjectCancel,
        reply: Sender<(Result<InjectOutcome, InjectError>, Option<u64>)>,
    },
    CloseSession {
        owner: u64,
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
        let (capture_client, capture_stream_receiver) = CaptureStreams::channel();
        std::thread::Builder::new()
            .name("neha-wayland-portal".into())
            .spawn(move || {
                runtime.block_on(async move {
                    // One task owns the on-demand PipeWire screen-cast stream
                    // for the life of this bridge.
                    tokio::spawn(wayland_capture_stream::run(capture_stream_receiver));
                    let portal = Arc::new(Portal::default());
                    while let Some(command) = receiver.recv().await {
                        // Every command runs as its own task on the single
                        // portal runtime. A 60-second consent wait or a long
                        // text submission therefore cannot starve a capture or
                        // a close request; the state lock is only ever held
                        // across short bookkeeping, never across a portal call.
                        let portal = Arc::clone(&portal);
                        let capture_client = capture_client.clone();
                        match command {
                            Command::Capture { preference, reply } => {
                                tokio::spawn(async move {
                                    let result = tokio::time::timeout(
                                        CAPTURE_TIMEOUT,
                                        portal.capture_picture(preference, &capture_client),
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
                                owner,
                                sent_at,
                                event,
                                session_cancel,
                                call_cancel,
                                reply,
                            } => {
                                tokio::spawn(async move {
                                    let result = portal
                                        .inject(
                                            owner,
                                            sent_at,
                                            event,
                                            &session_cancel,
                                            &call_cancel,
                                        )
                                        .await;
                                    let _ = reply.send(result);
                                });
                            }
                            Command::CloseSession {
                                owner,
                                expected_epoch,
                                reply,
                            } => {
                                tokio::spawn(async move {
                                    let result =
                                        portal.close_session(owner, expected_epoch).await;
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

    fn capture(
        &self,
        preference: CaptureMode,
    ) -> Result<neha_computer::picture::CapturedPicture, String> {
        let (reply, response) = mpsc::channel();
        self.send(Command::Capture { preference, reply })?;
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
        owner: u64,
    ) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
        if cancel.is_cancelled() {
            return (Ok(InjectOutcome::Cancelled), None);
        }
        let wait = input_wait_for(&event);
        self.inject_with_wait(event, cancel, owner, wait)
    }

    fn inject_with_wait(
        &self,
        event: ControlEvent,
        cancel: &InjectCancel,
        owner: u64,
        wait: Duration,
    ) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
        let text = matches!(&event, ControlEvent::Text { .. });
        // The portal task gets its own cancellation token: a cancelled or
        // timed-out wait must stop it before the abandoned event types or
        // presses keys nobody will track or release. The caller's token is
        // carried separately so a timeout does not discard a consent grant
        // approved after the bridge stopped waiting.
        let call_cancel = InjectCancel::new();
        let (reply, response) = mpsc::channel();
        if let Err(reason) = self.send(Command::Inject {
            owner,
            sent_at: Instant::now(),
            event,
            session_cancel: cancel.clone(),
            call_cancel: call_cancel.clone(),
            reply,
        }) {
            return (Err(InjectError::Protected(reason)), None);
        }
        await_inject(&response, cancel, &call_cancel, wait, text)
    }

    fn close_input_session(
        &self,
        owner: u64,
        expected_epoch: Option<u64>,
    ) -> Result<CloseOutcome, String> {
        let (reply, response) = mpsc::channel();
        self.send(Command::CloseSession {
            owner,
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

/// Waits for one injected event's answer while honouring cancellation.
///
/// The caller's session token is polled so a cancelled wait returns promptly
/// instead of sleeping through the whole event budget. A timeout or
/// cancellation raises only the delivery token, so an abandoned portal task
/// stops before it executes more keys or pointer actions while a timeout
/// leaves the caller's token live for a grant approved after the wait.
fn await_inject(
    response: &mpsc::Receiver<(Result<InjectOutcome, InjectError>, Option<u64>)>,
    cancel: &InjectCancel,
    call_cancel: &InjectCancel,
    wait: Duration,
    text: bool,
) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
    let started = Instant::now();
    loop {
        if cancel.is_cancelled() {
            call_cancel.cancel();
            return (Ok(InjectOutcome::Cancelled), None);
        }
        let elapsed = started.elapsed();
        if elapsed >= wait {
            call_cancel.cancel();
            return inject_timeout(text);
        }
        match response.recv_timeout((wait - elapsed).min(INJECT_POLL)) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return (
                    Err(InjectError::Protected(
                        "the Wayland portal bridge stopped".to_owned(),
                    )),
                    None,
                );
            }
        }
    }
}

fn inject_timeout(text: bool) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
    (
        Err(InjectError::Unsupported(if text {
            "the desktop portal did not finish typing the text in time".to_owned()
        } else {
            "the desktop portal is waiting for remote-control permission; approve its dialog and try again"
                .to_owned()
        })),
        None,
    )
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
    /// Identity of the input channel that opened the cached session.
    owner: u64,
    epoch: u64,
}

impl<T> Default for EpochSlot<T> {
    fn default() -> Self {
        Self {
            cached: CachedSession::default(),
            owner: 0,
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

    fn install(&mut self, session: T, owner: u64, epoch: u64) {
        self.cached.session = Some(session);
        self.cached.closing = false;
        self.owner = owner;
        self.epoch = epoch;
    }

    /// Begins a close when this owner may close the cached or opening state.
    ///
    /// An owner closes its own session regardless of the caller's (possibly
    /// stale) epoch: the owner's epoch is tracked here, not by the waiting
    /// caller. A closing session may be retried by any owner because no input
    /// can use it. `owner == 0` keeps the legacy epoch-matched behavior.
    fn begin_close(
        &mut self,
        owner: u64,
        expected_epoch: Option<u64>,
        owns_pending: bool,
    ) -> CloseDecision<T> {
        let present = self.cached.session.is_some();
        let closing = present && !self.cached.accepts_input();
        let applies = if owner == 0 {
            match expected_epoch {
                Some(expected) => present && self.epoch == expected,
                None => true,
            }
        } else {
            (present && (self.owner == owner || closing)) || owns_pending
        };
        if !applies {
            return CloseDecision::Stale;
        }
        match self.cached.begin_close() {
            Some(session) => CloseDecision::Close(session.clone()),
            None => CloseDecision::Nothing,
        }
    }

    fn close_succeeded(&mut self) {
        self.cached.close_succeeded();
        self.owner = 0;
        self.epoch = 0;
    }

    fn close_failed(&mut self) {
        self.cached.close_failed();
    }
}

/// The mutable state the portal runtime tasks share.
struct PortalState<T = Arc<InputSession>> {
    /// The granted remote-control session for the current control period.
    session: EpochSlot<T>,
    next_epoch: u64,
    /// Whether one task is waiting for the consent dialog to open a session.
    opening: bool,
    /// Input channel whose open request is pending while `opening` is true.
    opening_owner: u64,
    /// Incremented by every close request that applies to the current state;
    /// an open that started before a close discards the session it obtains.
    close_requests: u64,
    /// When the cached input session became usable.
    ready_at: Option<Instant>,
    /// Until when input waits before asking the portal for a session again.
    retry_after: Option<Instant>,
}

impl<T> Default for PortalState<T> {
    fn default() -> Self {
        Self {
            session: EpochSlot::default(),
            next_epoch: 0,
            opening: false,
            opening_owner: 0,
            close_requests: 0,
            ready_at: None,
            retry_after: None,
        }
    }
}

impl<T: Clone> PortalState<T> {
    /// Starts one consent-dialog request and returns the close token it must
    /// still match when the request answers.
    fn begin_open(&mut self, owner: u64) -> u64 {
        self.opening = true;
        self.opening_owner = owner;
        self.close_requests
    }

    /// Whether an open that started with `token` for `owner` still owns the
    /// cache and did not see the caller's session cancellation when the portal
    /// answered. A timed-out event cancels only its delivery token, so a grant
    /// approved after that timeout is still retained.
    fn open_is_current(&self, token: u64, owner: u64, cancelled: bool) -> bool {
        !cancelled
            && self.close_requests == token
            && self.opening
            && self.opening_owner == owner
            && self.session.current().is_none()
            && self.session.accepts_input()
    }

    /// Applies one close request to the cache.
    fn begin_close(&mut self, owner: u64, expected_epoch: Option<u64>) -> CloseDecision<T> {
        let owns_pending = self.opening && owner != 0 && self.opening_owner == owner;
        let decision = self
            .session
            .begin_close(owner, expected_epoch, owns_pending);
        if matches!(decision, CloseDecision::Stale) {
            return decision;
        }
        self.close_requests = self.close_requests.wrapping_add(1);
        if matches!(decision, CloseDecision::Nothing) {
            self.session.close_succeeded();
            self.ready_at = None;
            self.retry_after = None;
        }
        if owns_pending {
            self.ready_at = None;
            self.retry_after = None;
        }
        decision
    }

    /// Allocates the next monotonic epoch for a session this state owns.
    fn next_epoch(&mut self) -> u64 {
        self.next_epoch = self.next_epoch.wrapping_add(1).max(1);
        self.next_epoch
    }

    /// Installs an opened session for `owner` at `epoch`.
    fn install(&mut self, owner: u64, epoch: u64, session: T) {
        self.session.install(session, owner, epoch);
        self.opening = false;
        self.opening_owner = 0;
        self.ready_at = Some(Instant::now());
        self.retry_after = None;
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
    /// Test replacement for the consent request, which returns after its
    /// gate is released so a test can observe the opening state.
    #[cfg(test)]
    open_override: Option<OpenOverride>,
}

#[cfg(test)]
type OpenOverride = Arc<dyn Fn() -> PortalFuture<'static, InputSession> + Send + Sync>;

impl Portal {
    async fn open_session(&self) -> Result<InputSession, String> {
        #[cfg(test)]
        if let Some(open) = &self.open_override {
            return open().await;
        }
        open_input_session().await
    }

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

    async fn capture_screenshot(&self) -> Result<neha_computer::picture::CapturedPicture, String> {
        let mut screenshot = self.screenshot.lock().await;
        if screenshot.is_none() {
            *screenshot = Some(ScreenshotProxy::new().await.map_err(portal)?);
        }
        let request = screenshot
            .as_ref()
            .expect("a screenshot proxy exists")
            .screenshot(None, ScreenshotOptions::default().set_interactive(false))
            .await;
        let path = request
            .map_err(portal)
            .and_then(|request| request.response().map_err(portal))
            .and_then(|response| file_path(response.uri().as_str()));
        let result = match path {
            Ok(path) => {
                // Reading the screenshot file and decoding its pixels are
                // blocking work; keep them off the portal's runtime thread.
                match tokio::task::spawn_blocking(move || {
                    let bytes = read_screenshot(&path)?;
                    // The portal allocates one file for every request, and a
                    // capture loop would otherwise leave one screenshot per frame
                    // behind. The bytes are already read.
                    let _ = std::fs::remove_file(&path);
                    decode_screenshot(&bytes)
                })
                .await
                {
                    Ok(result) => result,
                    Err(error) => Err(format!(
                        "the desktop portal's screenshot task did not finish: {error}"
                    )),
                }
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(frame) => self.accept_capture(frame).await,
            Err(error) => {
                // The proxy may name a portal that went away; the next frame
                // asks for a fresh one instead of keeping a stale connection.
                *screenshot = None;
                Err(error)
            }
        }
    }

    /// Records a frame's shape and refuses a capture whose display shape no
    /// longer matches the open control session's stream.
    async fn accept_capture(
        &self,
        frame: neha_computer::picture::CapturedPicture,
    ) -> Result<neha_computer::picture::CapturedPicture, String> {
        let picture = &frame.picture;
        let shape = CaptureShape {
            display: (picture.display_width, picture.display_height),
            frame: (picture.width, picture.height),
        };
        super::note_direct_capture_shape(shape);
        let size = {
            let state = self.state.lock().await;
            state.session.current().map(|session| session.size)
        };
        if let Some(size) = size
            && let Some(error) = capture_shape_error(shape.display, size)
        {
            return Err(error);
        }
        Ok(frame)
    }

    /// A slow stream leaves the rest of the frame budget to Screenshot.
    /// A pending ScreenCast grant can still serve a later frame.
    async fn capture_picture(
        &self,
        preference: CaptureMode,
        streams: &CaptureStreams,
    ) -> Result<neha_computer::picture::CapturedPicture, String> {
        if preference == CaptureMode::PipeWire
            && let Some(frame) = streams.frame(CAPTURE_STREAM_WAIT).await
        {
            let encoded =
                tokio::task::spawn_blocking(move || Arc::unwrap_or_clone(frame).into_picture())
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|picture| picture);
            match encoded {
                Ok(picture) => return self.accept_capture(picture).await,
                Err(error) => {
                    tracing::warn!(%error, "cannot encode a PipeWire frame; using a portal screenshot")
                }
            }
        }
        self.capture_screenshot().await
    }

    async fn close_session(
        &self,
        owner: u64,
        expected_epoch: Option<u64>,
    ) -> Result<CloseOutcome, String> {
        let _close = self.close_lock.lock().await;
        let decision = self.state.lock().await.begin_close(owner, expected_epoch);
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
        owner: u64,
        sent_at: Instant,
        event: ControlEvent,
        session_cancel: &InjectCancel,
        cancel: &InjectCancel,
    ) -> (Result<InjectOutcome, InjectError>, Option<u64>) {
        if cancel.is_cancelled() || session_cancel.is_cancelled() {
            return (Ok(InjectOutcome::Cancelled), None);
        }
        let synthetic_release = is_synthetic_release(&event);
        // Resolve or open the session before taking `inject_order`: the
        // consent wait can last SESSION_TIMEOUT, and while it runs a second
        // input must observe `state.opening` and answer "still being
        // requested" immediately instead of blocking behind this event. The
        // state lock is released before waiting for the dialog.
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
                if owner != 0 && state.session.owner != owner {
                    if synthetic_release {
                        // The session belongs to a newer owner; the old
                        // channel's synthetic release has nothing to release
                        // here and must not inject into the new session.
                        return (Ok(InjectOutcome::Applied), state.session.epoch());
                    }
                    return (
                        Err(InjectError::Protected(
                            "the desktop portal's remote-control session belongs to another controller"
                                .to_owned(),
                        )),
                        state.session.epoch(),
                    );
                }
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
                let close_token = state.begin_open(owner);
                drop(state);
                let started = tokio::time::timeout(SESSION_TIMEOUT, self.open_session()).await;
                let mut state = self.state.lock().await;
                match started {
                    Ok(Ok(mut new_session)) => {
                        if !state.open_is_current(close_token, owner, session_cancel.is_cancelled())
                        {
                            // A close arrived while the consent dialog was
                            // pending, control ended, or another session
                            // appeared: never keep a grant nobody asked for.
                            state.retry_after = None;
                            state.ready_at = None;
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
                                    let epoch = state.next_epoch();
                                    new_session.epoch = epoch;
                                    new_session.owner = owner;
                                    state.session.install(Arc::new(new_session), owner, epoch);
                                    state.session.close_failed();
                                    state.ready_at = None;
                                    state.retry_after = None;
                                }
                            }
                            let mut state = self.state.lock().await;
                            state.opening = false;
                            state.opening_owner = 0;
                            return (
                                Err(InjectError::Unsupported(
                                    "the desktop portal's remote-control session was closed while it was starting"
                                        .to_owned(),
                                )),
                                None,
                            );
                        }
                        let epoch = state.next_epoch();
                        new_session.epoch = epoch;
                        new_session.owner = owner;
                        state.install(owner, epoch, Arc::new(new_session));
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
                        state.opening = false;
                        state.opening_owner = 0;
                        state.retry_after = Some(Instant::now() + INIT_RETRY);
                        return (
                            Err(InjectError::Unsupported(format!(
                                "the desktop portal's remote-control session is unavailable: {error}"
                            ))),
                            None,
                        );
                    }
                    Err(_) => {
                        state.opening = false;
                        state.opening_owner = 0;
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
        // Serialize actual input events only; a consent wait never holds this
        // lock.
        let _order = self.inject_order.lock().await;
        if cancel.is_cancelled() {
            return (Ok(InjectOutcome::Cancelled), Some(epoch));
        }
        let shape = wayland_capture_shape();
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
        let outcome = send_event(session.as_ref(), event, shape, cancel).await;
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
    /// Input channel that opened this session; its closes and reuse are
    /// fenced to this owner.
    owner: u64,
    /// Monotonic identity of this granted session; a close names the epoch it
    /// intends to close so a stale worker cannot close a newer session.
    epoch: u64,
    /// Set when a close starts, so a long text loop stops before its next
    /// character even while the close call is in flight.
    closed: AtomicBool,
    /// Keysyms currently held down in this session, so a text submission
    /// knows which modifiers to release and restore.
    held_keys: std::sync::Mutex<BTreeSet<u32>>,
}

impl InputSession {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn held_modifiers(&self) -> Vec<u32> {
        self.held_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .filter(|keysym| MODIFIER_KEYSYMS.contains(keysym))
            .collect()
    }

    fn remember_key(&self, keysym: u32, pressed: bool) {
        let mut held = self
            .held_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pressed {
            held.insert(keysym);
        } else {
            held.remove(&keysym);
        }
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
        owner: 0,
        epoch: 0,
        closed: AtomicBool::new(false),
        held_keys: std::sync::Mutex::new(BTreeSet::new()),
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

type PortalFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// The portal session operations one viewer event needs.
///
/// The daemon uses the real [`InputSession`]; unit tests substitute a scripted
/// session to observe modifier release, typing, and cancellation order without
/// a desktop portal.
trait EventSession: Send + Sync {
    fn size(&self) -> (u32, u32);
    fn is_closed(&self) -> bool;
    fn held_modifiers(&self) -> Vec<u32>;
    fn remember_key(&self, keysym: u32, pressed: bool);
    fn keysym<'a>(&'a self, keysym: i32, pressed: bool) -> PortalFuture<'a, ()>;
    fn pointer_motion_absolute<'a>(&'a self, x: f64, y: f64) -> PortalFuture<'a, ()>;
    fn pointer_button<'a>(&'a self, button: i32, pressed: bool) -> PortalFuture<'a, ()>;
    fn pointer_axis_discrete<'a>(&'a self, axis: Axis, steps: i32) -> PortalFuture<'a, ()>;
}

impl EventSession for InputSession {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn is_closed(&self) -> bool {
        InputSession::is_closed(self)
    }

    fn held_modifiers(&self) -> Vec<u32> {
        InputSession::held_modifiers(self)
    }

    fn remember_key(&self, keysym: u32, pressed: bool) {
        InputSession::remember_key(self, keysym, pressed);
    }

    fn keysym<'a>(&'a self, keysym: i32, pressed: bool) -> PortalFuture<'a, ()> {
        Box::pin(async move { InputSession::keysym(self, keysym, pressed).await })
    }

    fn pointer_motion_absolute<'a>(&'a self, x: f64, y: f64) -> PortalFuture<'a, ()> {
        Box::pin(async move { InputSession::pointer_motion_absolute(self, x, y).await })
    }

    fn pointer_button<'a>(&'a self, button: i32, pressed: bool) -> PortalFuture<'a, ()> {
        Box::pin(async move { InputSession::pointer_button(self, button, pressed).await })
    }

    fn pointer_axis_discrete<'a>(&'a self, axis: Axis, steps: i32) -> PortalFuture<'a, ()> {
        Box::pin(async move { InputSession::pointer_axis_discrete(self, axis, steps).await })
    }
}

#[derive(Debug)]
enum EventFailure {
    /// The event itself is outside what this backend injects.
    Refused(String),
    /// The screenshot and the screen-cast stream no longer describe the same
    /// display shape, so coordinates cannot be mapped safely.
    Protected(String),
    /// The portal refused or failed the call; the session may be gone.
    Portal(String),
}

async fn send_event<S: EventSession>(
    session: &S,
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
            let (x, y) = map_pointer(x, y, session.size(), shape).map_err(|error| match error {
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
            let raw_keysym = keysym;
            let keysym = portal_keysym(keysym).map_err(EventFailure::Refused)?;
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            session
                .keysym(keysym, pressed)
                .await
                .map_err(EventFailure::Portal)?;
            session.remember_key(raw_keysym, pressed);
            Ok(InjectOutcome::Applied)
        }
        ControlEvent::Text { ref text } => {
            // Resolve every character before typing any of them, so text the
            // portal cannot name types nothing.
            let keysyms = text
                .chars()
                .map(|character| portal_keysym(text_keysym_of(character)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(EventFailure::Refused)?;
            if stopped() {
                return Ok(InjectOutcome::Cancelled);
            }
            // A held Control/Alt/Super/Shift would turn the characters into
            // shortcuts or shifted symbols. Put every held modifier up before
            // typing, and restore them only when the submission completes
            // normally; cancellation leaves them up because the caller's
            // release cleanup (or the closed session) owns them.
            let modifiers = session.held_modifiers();
            for &modifier in &modifiers {
                let keysym = i32::try_from(modifier).map_err(|_| {
                    EventFailure::Refused("modifier keysym is out of range".to_owned())
                })?;
                session
                    .keysym(keysym, false)
                    .await
                    .map_err(EventFailure::Portal)?;
                session.remember_key(modifier, false);
            }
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
            let cancelled = stopped();
            if !cancelled {
                for &modifier in &modifiers {
                    if stopped() {
                        break;
                    }
                    let keysym = i32::try_from(modifier).map_err(|_| {
                        EventFailure::Refused("modifier keysym is out of range".to_owned())
                    })?;
                    session
                        .keysym(keysym, true)
                        .await
                        .map_err(EventFailure::Portal)?;
                    session.remember_key(modifier, true);
                }
            }
            Ok(if sent > 0 || !cancelled {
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
    let screencast_ok = matches!(&screencast, Ok(proxy) if proxy.version() >= 1);
    let control_ok =
        matches!((&remote_desktop, &screencast), (Ok(remote), Ok(_)) if remote.version() >= 2);
    if !screenshot_ok && !screencast_ok && !control_ok {
        let error = match (screenshot, remote_desktop, screencast) {
            (Err(error), ..) => error,
            (_, Err(error), _) => error,
            (_, _, Err(error)) => error,
            _ => {
                return Err(
                    "the desktop portal lacks a Screenshot or ScreenCast interface and a keyboard-capable RemoteDesktop interface"
                        .to_owned(),
                );
            }
        };
        return Err(format!("the desktop portal is unavailable: {error}"));
    }
    Ok(PortalStatus {
        screenshot: screenshot_ok,
        screencast: screencast_ok,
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
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| {
            format!("the desktop portal's screenshot file could not be read: {error}")
        })?;
    let metadata = file.metadata().map_err(|error| {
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
    let mut bytes = Vec::new();
    file.take(MAX_SCREENSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!("the desktop portal's screenshot file could not be read: {error}")
        })?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_SCREENSHOT_BYTES {
        return Err(format!(
            "the desktop portal's screenshot is {} bytes, outside the accepted range",
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn decode_screenshot(bytes: &[u8]) -> Result<neha_computer::picture::CapturedPicture, String> {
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
    neha_computer::picture::encode_captured(rgb.into_raw(), width, height)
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
    let fitted = neha_computer::picture::fit(shape.display.0, shape.display.1);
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
    let (x, y) = neha_computer::picture::map_to_display(point, shape.frame, stream);
    Ok((f64::from(x), f64::from(y)))
}

/// Whether two pixel sizes describe the same display shape, allowing one
/// percent for rounding between a scaled screenshot and logical stream size.
///
/// Capture and control are separate portal grants, so an equal shape is
/// necessary for safe coordinate mapping but does not prove both grants name
/// the same physical display: the user may choose two monitors of the same
/// size in the two portal dialogs.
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
    fn a_portal_can_capture_through_screencast_when_screenshot_is_unavailable() {
        let screencast_only = PortalStatus {
            screenshot: false,
            screencast: true,
            control: false,
        };
        assert!(capture_support_error(screencast_only, true).is_none());
        assert!(capture_support_error(screencast_only, false).is_some());
        let screenshot_only = PortalStatus {
            screenshot: true,
            screencast: false,
            control: false,
        };
        assert!(capture_support_error(screenshot_only, false).is_none());
        let none = PortalStatus {
            screenshot: false,
            screencast: false,
            control: false,
        };
        assert!(capture_support_error(none, true).is_some());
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
            frame: neha_computer::picture::fit(3840, 1080),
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
        let frame = decode_screenshot(&png).unwrap();
        let picture = frame.picture;
        assert_eq!((picture.width, picture.height), (2, 2));
        assert_eq!((picture.display_width, picture.display_height), (2, 2));
        assert_eq!(picture.media_type, neha_computer::picture::MEDIA_TYPE);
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
            close_input_session(0, None),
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
        let cancel = InjectCancel::new();
        portal.state.lock().await.session.cached.closing = true;
        let (error, epoch) = portal
            .inject(
                0,
                Instant::now(),
                ControlEvent::Pointer { x: 1, y: 1 },
                &cancel,
                &cancel,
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
        let cancel = InjectCancel::new();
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
            let (result, epoch) = portal.inject(0, now, event, &cancel, &cancel).await;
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
    fn only_the_owning_channel_closes_a_healthy_session_even_with_a_stale_epoch() {
        let mut slot = EpochSlot::<u64>::default();
        slot.install(11, 1, 1);
        assert_eq!(
            slot.begin_close(2, Some(1), false),
            CloseDecision::Stale,
            "another channel cannot close a healthy session"
        );
        assert_eq!(
            slot.begin_close(1, Some(99), false),
            CloseDecision::Close(11),
            "the owning channel closes its own session despite a stale caller epoch"
        );
        slot.close_failed();
        assert!(!slot.accepts_input());
        assert_eq!(
            slot.begin_close(2, Some(1), false),
            CloseDecision::Close(11),
            "a closing residue may be retried by a newer owner"
        );
        slot.close_succeeded();
        assert_eq!(slot.epoch(), None);

        // A reconnected channel (owner 2) opens epoch 2; the old owner 1
        // must not close it.
        slot.install(22, 2, 2);
        assert_eq!(slot.begin_close(1, Some(1), false), CloseDecision::Stale);
        assert_eq!(slot.current(), Some(&22), "the new session is untouched");
        assert!(slot.accepts_input(), "the new session still takes input");
        assert_eq!(
            slot.begin_close(1, Some(2), false),
            CloseDecision::Stale,
            "knowing the new epoch does not let a stale owner close it"
        );
        assert_eq!(
            slot.begin_close(0, Some(1), false),
            CloseDecision::Stale,
            "the legacy epoch-matched close also refuses a stale epoch"
        );
        assert_eq!(
            slot.begin_close(2, Some(2), false),
            CloseDecision::Close(22)
        );
        slot.close_succeeded();
        assert_eq!(slot.epoch(), None);
        assert_eq!(
            slot.begin_close(2, Some(2), false),
            CloseDecision::Stale,
            "closing a session that already closed changes nothing"
        );
    }

    #[test]
    fn a_timed_out_open_that_installs_a_later_epoch_is_closed_by_its_owner() {
        let mut slot = EpochSlot::<u64>::default();
        slot.install(11, 7, 1);
        slot.close_succeeded();
        // The caller timed out while the consent request was still pending,
        // so its locally observed epoch remained 1. The portal task later
        // installs epoch 2 for the same owner.
        slot.install(22, 7, 2);
        assert_eq!(
            slot.begin_close(7, Some(1), false),
            CloseDecision::Close(22),
            "the owner closes the session it acquired even when the caller's epoch is stale"
        );
    }

    #[test]
    fn a_close_invalidates_only_its_owners_pending_open() {
        let mut state = PortalState::<u64>::default();
        let close_token = state.begin_open(7);
        assert!(state.open_is_current(close_token, 7, false));
        assert!(
            matches!(state.begin_close(9, Some(1)), CloseDecision::Stale),
            "another owner's close is not this open's close"
        );
        assert!(
            state.open_is_current(close_token, 7, false),
            "a stale owner cannot invalidate a newer channel's pending consent"
        );
        assert!(
            !state.open_is_current(close_token, 7, true),
            "cancellation observed after the consent dialog returns discards the grant"
        );
        assert!(matches!(
            state.begin_close(7, Some(1)),
            CloseDecision::Nothing
        ));
        assert!(
            !state.open_is_current(close_token, 7, false),
            "the owner's stale-epoch close still invalidates its own pending open"
        );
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

    struct FakeSession {
        size: (u32, u32),
        closed: AtomicBool,
        held: std::sync::Mutex<BTreeSet<u32>>,
        sent: std::sync::Mutex<Vec<(i32, bool)>>,
        cancel_on: std::sync::Mutex<Option<(usize, InjectCancel)>>,
    }

    impl FakeSession {
        fn new(size: (u32, u32)) -> Self {
            Self {
                size,
                closed: AtomicBool::new(false),
                held: std::sync::Mutex::new(BTreeSet::new()),
                sent: std::sync::Mutex::new(Vec::new()),
                cancel_on: std::sync::Mutex::new(None),
            }
        }

        fn sent(&self) -> Vec<(i32, bool)> {
            self.sent.lock().unwrap().clone()
        }

        fn held_modifier_keysyms(&self) -> Vec<u32> {
            self.held.lock().unwrap().iter().copied().collect()
        }
    }

    impl EventSession for FakeSession {
        fn size(&self) -> (u32, u32) {
            self.size
        }

        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }

        fn held_modifiers(&self) -> Vec<u32> {
            self.held
                .lock()
                .unwrap()
                .iter()
                .copied()
                .filter(|keysym| MODIFIER_KEYSYMS.contains(keysym))
                .collect()
        }

        fn remember_key(&self, keysym: u32, pressed: bool) {
            let mut held = self.held.lock().unwrap();
            if pressed {
                held.insert(keysym);
            } else {
                held.remove(&keysym);
            }
        }

        fn keysym<'a>(&'a self, keysym: i32, pressed: bool) -> PortalFuture<'a, ()> {
            Box::pin(async move {
                self.sent.lock().unwrap().push((keysym, pressed));
                let count = self.sent.lock().unwrap().len();
                if let Some((trigger, cancel)) = self.cancel_on.lock().unwrap().as_ref()
                    && count >= *trigger
                {
                    cancel.cancel();
                }
                Ok(())
            })
        }

        fn pointer_motion_absolute<'a>(&'a self, _x: f64, _y: f64) -> PortalFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }

        fn pointer_button<'a>(&'a self, _button: i32, _pressed: bool) -> PortalFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }

        fn pointer_axis_discrete<'a>(&'a self, _axis: Axis, _steps: i32) -> PortalFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn submitted_text_releases_and_restores_held_modifiers() {
        let session = FakeSession::new((960, 540));
        let cancel = InjectCancel::new();
        for keysym in [0xffe3, 0xffe9] {
            let outcome = send_event(
                &session,
                ControlEvent::Key {
                    keysym,
                    pressed: true,
                },
                None,
                &cancel,
            )
            .await
            .unwrap();
            assert_eq!(outcome, InjectOutcome::Applied);
        }
        assert_eq!(
            session.held_modifier_keysyms().last().copied(),
            Some(0xffe9)
        );

        let outcome = send_event(
            &session,
            ControlEvent::Text {
                text: "ab".to_owned(),
            },
            None,
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(outcome, InjectOutcome::Applied);
        assert_eq!(
            session.sent().as_slice(),
            [
                (0xffe3_i32, true),
                (0xffe9_i32, true),
                // The held modifiers go up before the literal text.
                (0xffe3_i32, false),
                (0xffe9_i32, false),
                (i32::from(b'a'), true),
                (i32::from(b'a'), false),
                (i32::from(b'b'), true),
                (i32::from(b'b'), false),
                // Restored after a normal completion.
                (0xffe3_i32, true),
                (0xffe9_i32, true),
            ]
        );
        assert_eq!(session.held_modifier_keysyms(), vec![0xffe3, 0xffe9]);
    }

    #[tokio::test]
    async fn cancelled_text_leaves_held_modifiers_up_and_never_restores_them() {
        let session = FakeSession::new((960, 540));
        let cancel = InjectCancel::new();
        send_event(
            &session,
            ControlEvent::Key {
                keysym: 0xffe3,
                pressed: true,
            },
            None,
            &cancel,
        )
        .await
        .unwrap();
        // Cancel after the first typed character completes; the second
        // character must not be typed and the held Control must stay up.
        *session.cancel_on.lock().unwrap() = Some((4, cancel.clone()));
        let outcome = send_event(
            &session,
            ControlEvent::Text {
                text: "ab".to_owned(),
            },
            None,
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            InjectOutcome::Applied,
            "text already typed is a partial success"
        );
        assert_eq!(
            session.sent().as_slice(),
            [
                (0xffe3_i32, true),
                (0xffe3_i32, false),
                (i32::from(b'a'), true),
                (i32::from(b'a'), false),
            ],
            "Control goes up before typing, and cancellation does not restore it"
        );
        assert!(
            session.held_modifier_keysyms().is_empty(),
            "a cancelled submission leaves cleanup to the release path"
        );
    }

    #[tokio::test]
    async fn text_cancelled_before_typing_leaves_held_modifiers_untouched() {
        let session = FakeSession::new((960, 540));
        session.remember_key(0xffe9, true);
        let cancel = InjectCancel::new();
        cancel.cancel();
        let outcome = send_event(
            &session,
            ControlEvent::Text {
                text: "a".to_owned(),
            },
            None,
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(outcome, InjectOutcome::Cancelled);
        assert!(session.sent().is_empty());
        assert_eq!(session.held_modifier_keysyms(), vec![0xffe9]);
    }

    #[tokio::test]
    async fn a_cancelled_event_never_touches_the_portal() {
        let cancel = InjectCancel::new();
        cancel.cancel();
        assert_eq!(
            inject(ControlEvent::Pointer { x: 4, y: 4 }, &cancel, 0),
            Ok(InjectOutcome::Cancelled),
            "a cancelled event returns before opening a session or reading policy"
        );
        assert!(
            BRIDGE.get().is_none(),
            "a cancelled event does not start the portal bridge"
        );
    }

    #[tokio::test]
    async fn a_second_input_during_consent_returns_immediately_and_close_works() {
        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let open_release = Arc::clone(&release);
        let portal = Arc::new(Portal {
            open_override: Some(Arc::new(move || {
                let entered = entered_tx.clone();
                let release = Arc::clone(&open_release);
                Box::pin(async move {
                    let _ = entered.send(());
                    release.notified().await;
                    Err("the consent dialog was dismissed".to_owned())
                }) as PortalFuture<'static, InputSession>
            })),
            ..Portal::default()
        });
        let owner = 7;
        let first = {
            let portal = Arc::clone(&portal);
            tokio::spawn(async move {
                let cancel = InjectCancel::new();
                portal
                    .inject(
                        owner,
                        Instant::now(),
                        ControlEvent::Pointer { x: 1, y: 1 },
                        &cancel,
                        &cancel,
                    )
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("the consent request starts")
            .expect("the entered signal arrives");
        {
            let state = portal.state.lock().await;
            assert!(state.opening, "the consent request is pending");
            assert!(state.session.current().is_none());
        }

        // The second input observes `opening` without waiting behind the
        // consent request on `inject_order`.
        let second_cancel = InjectCancel::new();
        let second = tokio::time::timeout(
            Duration::from_secs(1),
            portal.inject(
                owner,
                Instant::now(),
                ControlEvent::Pointer { x: 2, y: 2 },
                &second_cancel,
                &second_cancel,
            ),
        )
        .await
        .expect("the second input returns immediately");
        match second.0 {
            Err(InjectError::Unsupported(reason)) => {
                assert!(reason.contains("still being requested"), "{reason}");
            }
            other => panic!("expected a pending-session refusal, got {other:?}"),
        }

        // A close is not blocked by the pending consent dialog either.
        let closed =
            tokio::time::timeout(Duration::from_secs(1), portal.close_session(owner, None))
                .await
                .expect("close returns while consent is pending")
                .expect("close does not fail");
        assert_eq!(closed, CloseOutcome::NothingOpen);

        release.notify_one();
        let first = tokio::time::timeout(Duration::from_secs(5), first)
            .await
            .expect("the opening task finishes")
            .expect("the opening task does not panic");
        match first.0 {
            Err(InjectError::Unsupported(reason)) => {
                assert!(reason.contains("unavailable"), "{reason}");
            }
            other => panic!("expected the dismissed dialog refusal, got {other:?}"),
        }
        assert!(!portal.state.lock().await.opening);
    }

    #[test]
    fn a_cancelled_bridge_wait_wakes_promptly_and_cancels_the_task() {
        let (commands, mut received) = tokio::sync::mpsc::unbounded_channel();
        let bridge = Bridge { commands };
        let (result_tx, result_rx) = mpsc::channel();
        let cancel = InjectCancel::new();
        let waiting = cancel.clone();
        let handle = std::thread::spawn(move || {
            let result = bridge.inject(ControlEvent::Pointer { x: 3, y: 4 }, &waiting, 0);
            let _ = result_tx.send(result);
        });
        let command = received
            .blocking_recv()
            .expect("the bridge queues the injection");
        let (session_cancel, call_cancel) = match command {
            Command::Inject {
                session_cancel,
                call_cancel,
                ..
            } => (session_cancel, call_cancel),
            _ => panic!("expected an Inject command"),
        };
        let started = Instant::now();
        cancel.cancel();
        let result = result_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the cancelled wait returns promptly");
        assert_eq!(result, (Ok(InjectOutcome::Cancelled), None));
        assert!(
            session_cancel.is_cancelled(),
            "caller cancellation also cancels the session/open token"
        );
        assert!(
            call_cancel.is_cancelled(),
            "the abandoned portal task gets its own delivery cancellation token"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        handle.join().expect("the bridge thread ends");
    }

    #[test]
    fn a_timed_out_inject_wait_cancels_the_abandoned_task() {
        let (_reply, response) = mpsc::channel();
        let cancel = InjectCancel::new();
        let call_cancel = InjectCancel::new();
        let (result, epoch) = await_inject(
            &response,
            &cancel,
            &call_cancel,
            Duration::from_millis(5),
            false,
        );
        assert_eq!(epoch, None);
        match result {
            Err(InjectError::Unsupported(reason)) => {
                assert!(
                    reason.contains("waiting for remote-control permission"),
                    "{reason}"
                );
            }
            other => panic!("expected a timeout refusal, got {other:?}"),
        }
        assert!(
            call_cancel.is_cancelled(),
            "the abandoned portal task is cancelled on timeout"
        );
        assert!(
            !cancel.is_cancelled(),
            "a timeout cancels delivery only, not the caller's session token"
        );
    }

    #[test]
    fn a_timed_out_bridge_wait_keeps_the_session_token_live_for_a_late_grant() {
        let (commands, mut received) = tokio::sync::mpsc::unbounded_channel();
        let bridge = Bridge { commands };
        let (result_tx, result_rx) = mpsc::channel();
        let cancel = InjectCancel::new();
        let waiting = cancel.clone();
        let handle = std::thread::spawn(move || {
            let result = bridge.inject_with_wait(
                ControlEvent::Pointer { x: 3, y: 4 },
                &waiting,
                7,
                Duration::from_millis(5),
            );
            let _ = result_tx.send(result);
        });
        let command = received
            .blocking_recv()
            .expect("the bridge queues the injection");
        let (session_cancel, call_cancel) = match command {
            Command::Inject {
                session_cancel,
                call_cancel,
                ..
            } => (session_cancel, call_cancel),
            _ => panic!("expected an Inject command"),
        };
        let result = result_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the timed-out wait returns");
        assert_eq!(result, inject_timeout(false));
        assert!(
            call_cancel.is_cancelled(),
            "the abandoned event is cancelled before delivery"
        );
        assert!(
            !session_cancel.is_cancelled(),
            "the consent wait still owns its live session token after the caller stops waiting"
        );

        // The portal answers after the caller's wait timed out. Its pending
        // open is still current, so the grant is retained instead of closed
        // and the viewer can retry without another consent dialog.
        let mut state = PortalState::<u64>::default();
        let token = state.begin_open(7);
        assert!(
            state.open_is_current(token, 7, session_cancel.is_cancelled()),
            "a grant approved after the wait timeout is kept"
        );

        // Real control cancellation still discards a pending grant.
        cancel.cancel();
        assert!(session_cancel.is_cancelled());
        assert!(
            !state.open_is_current(token, 7, session_cancel.is_cancelled()),
            "caller cancellation discards the pending open"
        );
        handle.join().expect("the bridge thread ends");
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

    #[test]
    fn read_screenshot_refuses_symlinks_empty_files_and_fifos_without_blocking() {
        let dir = tempfile::tempdir().unwrap();

        let regular = dir.path().join("shot.png");
        std::fs::write(&regular, b"png-bytes").unwrap();
        assert_eq!(read_screenshot(&regular).unwrap(), b"png-bytes");

        let link = dir.path().join("link.png");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert!(read_screenshot(&link).is_err());

        let empty = dir.path().join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        let error = read_screenshot(&empty).unwrap_err();
        assert!(error.contains("outside the accepted range"), "{error}");

        let fifo = dir.path().join("shot.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo creates a FIFO");
        let error = read_screenshot(&fifo).unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
    }
}
