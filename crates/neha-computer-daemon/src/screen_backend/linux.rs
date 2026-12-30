//! Verified X11 input for a Local Computer.
//!
//! The RFB viewer sends coordinates in the bounded capture frame. This module
//! maps them back to the display, resolves the application that would receive
//! the event, and refuses Neha's own process tree before the existing XTest
//! driver sends anything.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use x11rb::connection::RequestConnection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};
use x11rb::protocol::xtest::{ConnectionExt as _, X11_EXTENSION_NAME};

use crate::screen_backend::{InjectCancel, InjectError, InjectOutcome};
use crate::screen_driver::{DriverError, text_keysym_of};
use neha_computer::channel::ControlEvent;

/// How long an idle pointer/button/wheel route tolerates a transient pointer
/// grab before refusing.
///
/// Click-to-focus window managers (such as Openbox's synchronous `GrabButton`)
/// and apps that grab on press and ungrab asynchronously on release briefly
/// hold the pointer after a click. Releasing the server grab and retrying the
/// full verification within this window lets the WM or receiver finish its
/// replay/ungrab without weakening the fail-closed check against a real grab.
const TRANSIENT_POINTER_GRAB_WAIT: Duration = Duration::from_millis(250);
const TRANSIENT_POINTER_GRAB_POLL: Duration = Duration::from_millis(5);

type ButtonTarget = (Window, u32);

/// The client each successfully injected button press is still owed a release
/// on. A release must return to this exact window and process, not merely to an
/// unrelated application that happens to be under the pointer later.
static BUTTON_TARGETS: LazyLock<Mutex<HashMap<(String, u8), ButtonTarget>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Whether this display can be inspected and driven with XTest.
pub(super) fn control_available(display: &str) -> bool {
    crate::screen_driver::with_shared_driver(
        display,
        |_| false,
        |driver| {
            let (width, height) = driver.size();
            if width == 0
                || height == 0
                || super::frame_point(0, 0, u32::from(width), u32::from(height)).is_err()
            {
                return Ok(false);
            }
            let connection = driver.connection();
            let root = driver.root();
            let xtest = connection
                .extension_information(X11_EXTENSION_NAME)
                .ok()
                .flatten()
                .is_some()
                && connection
                    .xtest_get_version(2, 2)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some();
            Ok(xtest && has_verifiable_window(connection, root))
        },
    )
    .unwrap_or(false)
}

/// Verifies the event's receiving application, then injects it with XTest.
///
/// Only an event the display cannot express is [`InjectError::Unsupported`]:
/// the session keeps its route and only that event is refused. Any target
/// that cannot be verified, including a missing or malformed process owner,
/// an active grab, a target that moved during verification, or Neha's own
/// process tree, is [`InjectError::Protected`] so the caller ends the route and
/// releases every key and button still held.
pub(super) fn inject(
    display: &str,
    event: ControlEvent,
    cancel: &InjectCancel,
) -> Result<InjectOutcome, InjectError> {
    if cancel.is_cancelled() {
        return Ok(InjectOutcome::Cancelled);
    }
    if let ControlEvent::Button { button, .. } = &event
        && !(1..=3).contains(button)
    {
        return Err(unsupported(
            "only pointer buttons 1 through 3 are supported; use Wheel for scrolling",
        ));
    }
    crate::screen_driver::with_shared_driver(display, protected_driver, move |driver| {
        match &event {
            ControlEvent::Key { keysym, .. } if !driver.supports_key_sym(*keysym) => {
                return Err(unsupported(
                    "the display's keyboard map does not support this keysym",
                ));
            }
            // Local control never rewrites the shared keyboard map, so every
            // character must be typeable without borrowing a spare keycode.
            ControlEvent::Text { text }
                if text_keysyms(text)
                    .iter()
                    .any(|keysym| !driver.supports_key_sym(*keysym)) =>
            {
                return Err(unsupported(
                    "the display's keyboard map does not support this text",
                ));
            }
            _ => {}
        }
        let connection = driver.connection();
        let root = driver.root();
        let event = map_event(event, driver.size())?;
        let grab_deadline = Instant::now() + TRANSIENT_POINTER_GRAB_WAIT;
        loop {
            if cancel.is_cancelled() {
                return Ok(InjectOutcome::Cancelled);
            }
            if let ControlEvent::Button {
                button,
                pressed: false,
            } = &event
            {
                let original = held_button(display, *button)
                    .ok_or_else(|| unsupported("no verified press is held for this button"))?;
                if !button_is_down(connection, root, *button)? {
                    // The machine already released the physical button. There is no
                    // synthetic up to deliver, and a destroyed recipient must not keep
                    // the desktop blocked forever.
                    clear_button(display, *button, original);
                    return Ok(InjectOutcome::Applied);
                }
            }
            let held = held_target(display)?;
            let pointer_held = held.is_some()
                && matches!(
                    &event,
                    ControlEvent::Pointer { .. }
                        | ControlEvent::Button { .. }
                        | ControlEvent::Wheel { .. }
                );
            let owner = if pointer_held {
                held.expect("a held pointer event has a saved target")
            } else {
                target_owner(connection, root, &event)?
            };
            super::local::verify_input_pid(owner.1).map_err(protected)?;
            let pointed = if pointer_held {
                let pointed = target_owner(connection, root, &event)?;
                super::local::verify_input_pid(pointed.1).map_err(protected)?;
                Some(pointed)
            } else {
                None
            };
            let pressed_target = match &event {
                ControlEvent::Button {
                    button,
                    pressed: true,
                } => {
                    if held_button(display, *button).is_some() {
                        return Err(unsupported("this pointer button is already held"));
                    }
                    None
                }
                ControlEvent::Button {
                    button,
                    pressed: false,
                } => {
                    let original = held_button(display, *button)
                        .ok_or_else(|| unsupported("no verified press is held for this button"))?;
                    if original != owner {
                        return Err(protected(
                            "the button target changed since its verified press",
                        ));
                    }
                    Some(original)
                }
                _ => None,
            };
            // Process discovery is slower than an X round trip. The driver rechecks the
            // route on the same connection under a server grab, so no other client can
            // change focus or install a grab between that check and XTest injection.
            let mut pointer_grab_busy = false;
            let result = driver
                .inject_with_route(&event, cancel, |connection| {
                    let current = if pointer_held {
                        window_owner(connection, root, owner.0, None)
                    } else {
                        target_owner(connection, root, &event)
                    }
                    .map_err(|error| DriverError::Refused(error.into_message()))?;
                    if current != owner {
                        return Err(DriverError::Refused(
                            "the input target changed while it was being verified".into(),
                        ));
                    }
                    if let Some(pointed) = pointed {
                        let current_pointed = target_owner(connection, root, &event)
                            .map_err(|error| DriverError::Refused(error.into_message()))?;
                        if current_pointed != pointed {
                            return Err(DriverError::Refused(
                                "the pointer target changed while it was being verified".into(),
                            ));
                        }
                    }
                    if pointer_held {
                        Ok(())
                    } else {
                        match probe_input_grab(connection, root, &event) {
                            Ok(()) => Ok(()),
                            Err(GrabProbeError::PointerBusy(error)) => {
                                pointer_grab_busy = true;
                                Err(DriverError::Refused(error.into_message()))
                            }
                            Err(GrabProbeError::Refused(error)) => {
                                Err(DriverError::Refused(error.into_message()))
                            }
                        }
                    }
                })
                .map_err(protected);
            // `inject_with_route` has dropped its `ServerGrab` (flushing
            // `UngrabServer`), so yielding briefly lets a WM or client finish
            // releasing a transient click grab before we re-verify from scratch.
            if pointer_grab_busy {
                if cancel.is_cancelled() {
                    return Ok(InjectOutcome::Cancelled);
                }
                if Instant::now() < grab_deadline {
                    std::thread::sleep(TRANSIENT_POINTER_GRAB_POLL);
                    continue;
                }
            }
            if matches!(result, Ok(InjectOutcome::Applied)) {
                match &event {
                    ControlEvent::Button {
                        button,
                        pressed: true,
                    } => {
                        button_targets().insert((display.to_owned(), *button), owner);
                    }
                    ControlEvent::Button {
                        button,
                        pressed: false,
                    } => {
                        if let Some(original) = pressed_target {
                            clear_button(display, *button, original);
                        }
                    }
                    _ => {}
                }
            }
            return result;
        }
    })
}

fn button_targets() -> MutexGuard<'static, HashMap<(String, u8), ButtonTarget>> {
    BUTTON_TARGETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn held_button(display: &str, button: u8) -> Option<ButtonTarget> {
    button_targets().get(&(display.to_owned(), button)).copied()
}

/// Whether the X server still reports this pointer button down. Core X11's
/// mask covers buttons one through eight; an older button cannot be proven up
/// and is treated as still held.
fn button_is_down(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    button: u8,
) -> Result<bool, InjectError> {
    use x11rb::protocol::xproto::KeyButMask;

    if button == 0 || button > 8 {
        return Ok(true);
    }
    let reply = connection
        .query_pointer(root)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    let bit = 1u16 << (8 + button - 1);
    Ok(reply.mask & KeyButMask::from(bit) != KeyButMask::default())
}

fn clear_button(display: &str, button: u8, original: ButtonTarget) {
    let key = (display.to_owned(), button);
    let mut targets = button_targets();
    if targets.get(&key) == Some(&original) {
        targets.remove(&key);
    }
}

/// Returns the one client receiving held pointer input, or fails when held
/// buttons disagree about their recipient.
fn held_target(display: &str) -> Result<Option<ButtonTarget>, InjectError> {
    let mut target = None;
    for ((held_display, _), owner) in button_targets().iter() {
        if held_display != display {
            continue;
        }
        if target.is_some_and(|target| target != *owner) {
            return Err(protected(
                "held pointer buttons have different receiving clients",
            ));
        }
        target = Some(*owner);
    }
    Ok(target)
}

/// Whether the display has at least one viewable window whose process ownership
/// can be verified. An X server without `_NET_WM_PID`, or with only Neha's own
/// windows, stays read-only.
fn has_verifiable_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> bool {
    use x11rb::protocol::xproto::MapState;

    let Some(atom) = connection
        .intern_atom(true, b"_NET_WM_PID")
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        return false;
    };
    if atom.atom == 0 {
        return false;
    }
    if let Some(list) = connection
        .intern_atom(true, b"_NET_CLIENT_LIST")
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        && list.atom != 0
        && let Ok(clients) = property_u32s(connection, root, list.atom, AtomEnum::WINDOW.into())
    {
        for client in clients {
            let Some(attributes) = connection
                .get_window_attributes(client)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                continue;
            };
            if attributes.map_state == MapState::VIEWABLE
                && verifiable_pid(connection, client, atom.atom)
            {
                return true;
            }
        }
    }
    let mut queue = vec![root];
    let mut seen = HashSet::from([root]);
    for _ in 0..8 {
        let mut next = Vec::new();
        for window in queue {
            let Some(tree) = connection
                .query_tree(window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                continue;
            };
            for child in tree.children {
                if !seen.insert(child) {
                    continue;
                }
                let Some(attributes) = connection
                    .get_window_attributes(child)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                else {
                    continue;
                };
                if attributes.map_state != MapState::VIEWABLE {
                    continue;
                }
                if verifiable_pid(connection, child, atom.atom) {
                    return true;
                }
                next.push(child);
            }
        }
        if next.is_empty() {
            break;
        }
        queue = next;
    }
    false
}

/// Whether one window names a process outside Neha's own tree.
fn verifiable_pid(
    connection: &x11rb::rust_connection::RustConnection,
    window: Window,
    atom: u32,
) -> bool {
    let Ok(Some(pid)) = property_u32(connection, window, atom, AtomEnum::CARDINAL.into()) else {
        return false;
    };
    pid != 0 && super::local::verify_input_pid(pid).is_ok()
}

/// Maps the one event kind that carries frame coordinates.
fn map_event(event: ControlEvent, size: (u16, u16)) -> Result<ControlEvent, InjectError> {
    match event {
        ControlEvent::Pointer { x, y } => {
            let (x, y) = map_pointer(x, y, size)?;
            Ok(ControlEvent::Pointer { x, y })
        }
        _ => Ok(event),
    }
}

/// Returns the keysyms one submitted text types, with newline and tab asking
/// for Return and Tab rather than their C0 code points.
fn text_keysyms(text: &str) -> Vec<u32> {
    text.chars().map(text_keysym_of).collect()
}

/// Returns the owning client window and process an event will reach. A pointer event names its
/// destination; button and wheel events use the current pointer; key and text
/// events use the actual X input focus.
fn target_owner(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    event: &ControlEvent,
) -> Result<(Window, u32), InjectError> {
    match event {
        ControlEvent::Pointer { x, y } => {
            let window = window_at(connection, root, *x, *y)?;
            window_owner(connection, root, window, Some((*x, *y)))
        }
        ControlEvent::Button { .. } | ControlEvent::Wheel { .. } => {
            let (window, point) = pointer_window(connection, root)?;
            window_owner(connection, root, window, Some(point))
        }
        ControlEvent::Key { .. } | ControlEvent::Text { .. } => {
            let (window, point) = focus_window(connection, root)?;
            window_owner(connection, root, window, point)
        }
    }
}

enum GrabProbeError {
    PointerBusy(InjectError),
    Refused(InjectError),
}

/// Probes the relevant core grab while the driver holds the server grab. A
/// successful probe is released immediately; any existing grab keeps the input
/// route unverified and therefore fails closed.
///
/// The caller skips this probe while a verified button is held: this press may
/// have activated the receiver's own implicit or passive grab. A third-party
/// grab installed between that press and its release can still change routing,
/// because core X11 cannot name the active grab's owner. Held input therefore
/// rechecks both the saved client window/PID and the pointer-under target under
/// the same server grab, but cannot prove who owns a replacement grab.
fn probe_input_grab(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    event: &ControlEvent,
) -> Result<(), GrabProbeError> {
    use x11rb::protocol::xproto::{EventMask, GrabMode, GrabStatus};

    match event {
        ControlEvent::Key { .. } | ControlEvent::Text { .. } => {
            let reply = connection
                .grab_keyboard(
                    false,
                    root,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(|error| GrabProbeError::Refused(protected(error)))?
                .reply()
                .map_err(|error| GrabProbeError::Refused(protected(error)))?;
            if reply.status != GrabStatus::SUCCESS {
                return Err(GrabProbeError::Refused(protected(
                    "another X11 client owns the keyboard grab",
                )));
            }
            connection
                .ungrab_keyboard(x11rb::CURRENT_TIME)
                .map_err(|error| GrabProbeError::Refused(protected(error)))?
                .check()
                .map_err(|error| GrabProbeError::Refused(protected(error)))
        }
        ControlEvent::Pointer { .. } | ControlEvent::Button { .. } | ControlEvent::Wheel { .. } => {
            let reply = connection
                .grab_pointer(
                    false,
                    root,
                    EventMask::NO_EVENT,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    0u32,
                    0u32,
                    x11rb::CURRENT_TIME,
                )
                .map_err(|error| GrabProbeError::Refused(protected(error)))?
                .reply()
                .map_err(|error| GrabProbeError::Refused(protected(error)))?;
            if reply.status != GrabStatus::SUCCESS {
                let error = protected("another X11 client owns the pointer grab");
                return Err(
                    if matches!(
                        reply.status,
                        GrabStatus::ALREADY_GRABBED | GrabStatus::FROZEN
                    ) {
                        GrabProbeError::PointerBusy(error)
                    } else {
                        GrabProbeError::Refused(error)
                    },
                );
            }
            connection
                .ungrab_pointer(x11rb::CURRENT_TIME)
                .map_err(|error| GrabProbeError::Refused(protected(error)))?
                .check()
                .map_err(|error| GrabProbeError::Refused(protected(error)))
        }
    }
}

/// Maps one RFB-frame point to the display coordinates XTest expects.
///
/// A point outside the captured frame is an event the screen cannot express,
/// not a target that became unsafe, so it is refused as unsupported.
fn map_pointer(x: u16, y: u16, size: (u16, u16)) -> Result<(u16, u16), InjectError> {
    let (x, y) =
        super::frame_point(x, y, u32::from(size.0), u32::from(size.1)).map_err(unsupported)?;
    let x = u16::try_from(x).map_err(|_| unsupported("the pointer x coordinate is too large"))?;
    let y = u16::try_from(y).map_err(|_| unsupported("the pointer y coordinate is too large"))?;
    Ok((x, y))
}

/// Returns the window containing a point without moving the pointer.
fn window_at(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    x: u16,
    y: u16,
) -> Result<Window, InjectError> {
    let x = i16::try_from(x).map_err(|_| unsupported("the pointer x coordinate is too large"))?;
    let y = i16::try_from(y).map_err(|_| unsupported("the pointer y coordinate is too large"))?;
    let reply = connection
        .translate_coordinates(root, root, x, y)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    if !reply.same_screen || reply.child == 0 || reply.child == root {
        return Err(protected("the pointer is not over an application window"));
    }
    Ok(reply.child)
}

/// Returns the window currently under the pointer.
fn pointer_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Result<(Window, (u16, u16)), InjectError> {
    let reply = connection
        .query_pointer(root)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    if !reply.same_screen || reply.child == 0 || reply.child == root {
        return Err(protected("the pointer is not over an application window"));
    }
    let point = (
        u16::try_from(reply.root_x).map_err(|_| protected("the pointer is outside the display"))?,
        u16::try_from(reply.root_y).map_err(|_| protected("the pointer is outside the display"))?,
    );
    Ok((reply.child, point))
}

/// Returns the window that will receive key events.
fn focus_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Result<(Window, Option<(u16, u16)>), InjectError> {
    let focus = connection
        .get_input_focus()
        .map_err(protected)?
        .reply()
        .map_err(protected)?
        .focus;
    match focus {
        // PointerRoot means the window under the pointer receives the key.
        1 => pointer_window(connection, root).map(|(window, point)| (window, Some(point))),
        // With no input focus, EWMH's active window is the best available
        // description of the foreground application.
        0 => active_window(connection, root).map(|window| (window, None)),
        window if window == root => Err(protected("no application window has keyboard focus")),
        window => Ok((window, None)),
    }
}

/// Reads the EWMH active window when the server has no explicit input focus.
fn active_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Result<Window, InjectError> {
    let atom = intern(connection, b"_NET_ACTIVE_WINDOW")?;
    let window = property_u32(connection, root, atom, AtomEnum::WINDOW.into())?
        .filter(|window| *window != 0 && *window != root)
        .ok_or_else(|| protected("no application window has keyboard focus"))?;
    Ok(window)
}

/// Finds the owning client window and PID, walking from a child window to its
/// top-level client when necessary. Missing or malformed ownership fails closed.
fn window_owner(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    mut window: Window,
    point: Option<(u16, u16)>,
) -> Result<(Window, u32), InjectError> {
    let atom = intern(connection, b"_NET_WM_PID")?;
    let hit = window;
    let mut seen = HashSet::new();
    while window != 0 && window != root && seen.insert(window) {
        if let Some(pid) = property_u32(connection, window, atom, AtomEnum::CARDINAL.into())?
            .filter(|pid| *pid != 0)
        {
            return Ok((window, pid));
        }
        window = connection
            .query_tree(window)
            .map_err(protected)?
            .reply()
            .map_err(protected)?
            .parent;
    }
    if let Some(point) = point {
        return descendant_owner(connection, root, hit, atom, point, 0)?
            .ok_or_else(|| protected("the input target does not identify its owning process"));
    }
    Err(protected(
        "the input target does not identify its owning process",
    ))
}

/// Returns the process id owning the display's current keyboard focus.
///
/// Focus is resolved the same way Local input verification resolves it: an
/// explicit X input focus, the window under PointerRoot, or the EWMH active
/// window, then the client's `_NET_WM_PID` up its parent chain. `None` means
/// the focus cannot be attributed, so callers must fail closed.
pub(crate) fn focused_process(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Option<u32> {
    let (window, point) = focus_window(connection, root).ok()?;
    let (_client, pid) = window_owner(connection, root, window, point).ok()?;
    Some(pid)
}

/// Finds the client inside a window-manager frame. The topmost viewable child
/// containing the point is the receiving window; if it has no ownership, the
/// target fails closed instead of falling through to a window below it.
fn descendant_owner(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    window: Window,
    atom: u32,
    point: (u16, u16),
    depth: u32,
) -> Result<Option<(Window, u32)>, InjectError> {
    if depth >= 32 {
        return Ok(None);
    }
    let tree = connection
        .query_tree(window)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    for child in tree.children.into_iter().rev() {
        if !child_contains_point(connection, root, child, point)? {
            continue;
        }
        if let Some(pid) = property_u32(connection, child, atom, AtomEnum::CARDINAL.into())?
            .filter(|pid| *pid != 0)
        {
            return Ok(Some((child, pid)));
        }
        return descendant_owner(connection, root, child, atom, point, depth + 1);
    }
    Ok(None)
}

/// Whether a viewable child contains a root-coordinate point.
fn child_contains_point(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    child: Window,
    point: (u16, u16),
) -> Result<bool, InjectError> {
    use x11rb::protocol::xproto::MapState;

    let attributes = connection
        .get_window_attributes(child)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    if attributes.map_state != MapState::VIEWABLE {
        return Ok(false);
    }
    let geometry = connection
        .get_geometry(child)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    let origin = connection
        .translate_coordinates(child, root, 0, 0)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    let left = i32::from(origin.dst_x);
    let top = i32::from(origin.dst_y);
    let x = i32::from(point.0);
    let y = i32::from(point.1);
    Ok(x >= left
        && x < left + i32::from(geometry.width)
        && y >= top
        && y < top + i32::from(geometry.height))
}

/// Reads one well-formed 32-bit X property of the requested type.
fn property_u32(
    connection: &x11rb::rust_connection::RustConnection,
    window: Window,
    property: u32,
    type_: u32,
) -> Result<Option<u32>, InjectError> {
    let reply = connection
        .get_property(false, window, property, type_, 0, 1)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    if reply.format == 0 || reply.type_ != type_ || reply.bytes_after != 0 {
        return Ok(None);
    }
    let Some(mut values) = reply.value32() else {
        return Ok(None);
    };
    let value = values.next();
    if value.is_none() || values.next().is_some() {
        return Ok(None);
    }
    Ok(value)
}

/// Reads all 32-bit values of one X property.
fn property_u32s(
    connection: &x11rb::rust_connection::RustConnection,
    window: Window,
    property: u32,
    type_: u32,
) -> Result<Vec<u32>, InjectError> {
    let reply = connection
        .get_property(false, window, property, type_, 0, 4096)
        .map_err(protected)?
        .reply()
        .map_err(protected)?;
    if reply.format == 0 || reply.type_ != type_ || reply.bytes_after != 0 {
        return Ok(Vec::new());
    }
    let Some(values) = reply.value32() else {
        return Ok(Vec::new());
    };
    Ok(values.collect())
}

fn intern(
    connection: &x11rb::rust_connection::RustConnection,
    name: &[u8],
) -> Result<u32, InjectError> {
    connection
        .intern_atom(false, name)
        .map_err(protected)?
        .reply()
        .map(|reply| reply.atom)
        .map_err(protected)
}

/// The event itself has no expression on this screen; the route stays safe.
fn unsupported(error: impl std::fmt::Display) -> InjectError {
    InjectError::Unsupported(error.to_string())
}

/// The target or route can no longer be verified; control must end.
fn protected(error: impl std::fmt::Display) -> InjectError {
    InjectError::Protected(error.to_string())
}

/// Maps a display failure into the protected refuser for reused connections.
fn protected_driver(error: DriverError) -> InjectError {
    protected(error)
}

#[cfg(test)]
mod tests {
    use super::{map_pointer, text_keysyms};
    use crate::screen_backend::{InjectCancel, InjectOutcome};
    use neha_computer::channel::ControlEvent;

    #[test]
    fn a_frame_point_is_mapped_to_the_display_once() {
        assert_eq!(map_pointer(640, 360, (2560, 1440)), Ok((1280, 720)));
    }

    #[test]
    fn a_point_outside_the_capture_frame_is_refused() {
        assert!(map_pointer(1280, 720, (2560, 1440)).is_err());
        assert!(map_pointer(640, 721, (2560, 1440)).is_err());
    }

    #[test]
    fn submitted_text_names_return_tab_and_each_character() {
        assert_eq!(
            text_keysyms("a\n\t世"),
            vec![0x61, 0xff0d, 0xff09, 0x0100_4e16]
        );
    }

    #[test]
    fn a_cancelled_event_never_opens_the_display() {
        let cancel = InjectCancel::new();
        cancel.cancel();
        assert_eq!(
            super::inject(
                ":not-a-display",
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
                &cancel,
            ),
            Ok(InjectOutcome::Cancelled),
            "a cancelled event returns before opening the X display"
        );
    }
}
