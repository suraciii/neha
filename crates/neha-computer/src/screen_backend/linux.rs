//! Verified X11 input for a Local Computer.
//!
//! The RFB viewer sends coordinates in the bounded capture frame. This module
//! maps them back to the display, resolves the application that would receive
//! the event, and refuses Neha's own process tree before the existing XTest
//! driver sends anything.

use std::collections::HashSet;

use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};
use x11rb::protocol::xtest::{ConnectionExt as _, X11_EXTENSION_NAME};

use crate::channel::ControlEvent;
use crate::screen_driver::ScreenDriver;

/// Whether this display can be inspected and driven with XTest.
pub(super) fn control_available(display: &str) -> bool {
    let Ok(driver) = ScreenDriver::open(display) else {
        return false;
    };
    let (width, height) = driver.size();
    if width == 0
        || height == 0
        || super::frame_point(0, 0, u32::from(width), u32::from(height)).is_err()
    {
        return false;
    }
    let Ok((connection, screen)) = x11rb::connect(Some(display)) else {
        return false;
    };
    let Some(root) = connection.setup().roots.get(screen).map(|root| root.root) else {
        return false;
    };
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
    xtest && has_verifiable_window(&connection, root)
}

/// Verifies the event's receiving application, then injects it with XTest.
pub(super) fn inject(display: &str, event: ControlEvent) -> Result<(), String> {
    let driver = ScreenDriver::open(display).map_err(unsupported)?;
    let (connection, screen) = x11rb::connect(Some(display)).map_err(unsupported)?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .map(|root| root.root)
        .ok_or_else(|| unsupported("the display has no screen"))?;
    let first = target_event(&connection, root, event, driver.size())?;
    super::local::verify_input_pid(first.0)?;
    // Process discovery is slower than an X round trip. Re-read the receiving
    // window after it, and inject only if both the process and event still
    // describe the same target.
    let second = target_event(&connection, root, event, driver.size())?;
    if second != first {
        return Err(unsupported(
            "the input target changed while it was being verified",
        ));
    }
    driver.inject(second.1).map_err(unsupported)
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
    let mut queue = vec![root];
    let mut seen = HashSet::from([root]);
    let mut inspected = 0;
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
                inspected += 1;
                if inspected > 256 {
                    return false;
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
                if let Ok(Some(pid)) =
                    property_u32(connection, child, atom.atom, AtomEnum::CARDINAL.into())
                    && pid != 0
                    && super::local::verify_input_pid(pid).is_ok()
                {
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

/// The owning process an event will reach, and the event in display
/// coordinates. A pointer event names its destination; button and wheel events
/// use the current pointer; key events use the actual X input focus.
fn target_event(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    event: ControlEvent,
    size: (u16, u16),
) -> Result<(u32, ControlEvent), String> {
    match event {
        ControlEvent::Pointer { x, y } => {
            let (x, y) = map_pointer(x, y, size)?;
            let window = window_at(connection, root, x, y)?;
            let pid = window_pid(connection, root, window, Some((x, y)))?;
            Ok((pid, ControlEvent::Pointer { x, y }))
        }
        ControlEvent::Button { .. } | ControlEvent::Wheel { .. } => {
            let (window, point) = pointer_window(connection, root)?;
            let pid = window_pid(connection, root, window, Some(point))?;
            Ok((pid, event))
        }
        ControlEvent::Key { .. } => {
            let (window, point) = focus_window(connection, root)?;
            let pid = window_pid(connection, root, window, point)?;
            Ok((pid, event))
        }
    }
}

/// Maps one RFB-frame point to the display coordinates XTest expects.
fn map_pointer(x: u16, y: u16, size: (u16, u16)) -> Result<(u16, u16), String> {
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
) -> Result<Window, String> {
    let x = i16::try_from(x).map_err(|_| unsupported("the pointer x coordinate is too large"))?;
    let y = i16::try_from(y).map_err(|_| unsupported("the pointer y coordinate is too large"))?;
    let reply = connection
        .translate_coordinates(root, root, x, y)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
    if !reply.same_screen || reply.child == 0 || reply.child == root {
        return Err(unsupported("the pointer is not over an application window"));
    }
    Ok(reply.child)
}

/// Returns the window currently under the pointer.
fn pointer_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Result<(Window, (u16, u16)), String> {
    let reply = connection
        .query_pointer(root)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
    if !reply.same_screen || reply.child == 0 || reply.child == root {
        return Err(unsupported("the pointer is not over an application window"));
    }
    let point = (
        u16::try_from(reply.root_x)
            .map_err(|_| unsupported("the pointer is outside the display"))?,
        u16::try_from(reply.root_y)
            .map_err(|_| unsupported("the pointer is outside the display"))?,
    );
    Ok((reply.child, point))
}

/// Returns the window that will receive key events.
fn focus_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Result<(Window, Option<(u16, u16)>), String> {
    let focus = connection
        .get_input_focus()
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?
        .focus;
    match focus {
        // PointerRoot means the window under the pointer receives the key.
        1 => pointer_window(connection, root).map(|(window, point)| (window, Some(point))),
        // With no input focus, EWMH's active window is the best available
        // description of the foreground application.
        0 => active_window(connection, root).map(|window| (window, None)),
        window if window == root => Err(unsupported("no application window has keyboard focus")),
        window => Ok((window, None)),
    }
}

/// Reads the EWMH active window when the server has no explicit input focus.
fn active_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
) -> Result<Window, String> {
    let atom = intern(connection, b"_NET_ACTIVE_WINDOW")?;
    let window = property_u32(connection, root, atom, AtomEnum::WINDOW.into())?
        .filter(|window| *window != 0 && *window != root)
        .ok_or_else(|| unsupported("no application window has keyboard focus"))?;
    Ok(window)
}

/// Finds the owning client PID, walking from a child window to its top-level
/// client when necessary. Missing or malformed ownership fails closed.
fn window_pid(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    mut window: Window,
    point: Option<(u16, u16)>,
) -> Result<u32, String> {
    let atom = intern(connection, b"_NET_WM_PID")?;
    let hit = window;
    let mut seen = HashSet::new();
    while window != 0 && window != root && seen.insert(window) {
        if let Some(pid) = property_u32(connection, window, atom, AtomEnum::CARDINAL.into())?
            .filter(|pid| *pid != 0)
        {
            return Ok(pid);
        }
        window = connection
            .query_tree(window)
            .map_err(unsupported)?
            .reply()
            .map_err(unsupported)?
            .parent;
    }
    if let Some(point) = point {
        return descendant_pid(connection, root, hit, atom, point, 0)?
            .ok_or_else(|| unsupported("the input target does not identify its owning process"));
    }
    Err(unsupported(
        "the input target does not identify its owning process",
    ))
}

/// Finds the client inside a window-manager frame. The topmost viewable child
/// containing the point is the receiving window; if it has no ownership, the
/// target fails closed instead of falling through to a window below it.
fn descendant_pid(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    window: Window,
    atom: u32,
    point: (u16, u16),
    depth: u32,
) -> Result<Option<u32>, String> {
    if depth >= 32 {
        return Ok(None);
    }
    let tree = connection
        .query_tree(window)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
    for child in tree.children.into_iter().rev() {
        if !child_contains_point(connection, root, child, point)? {
            continue;
        }
        if let Some(pid) = property_u32(connection, child, atom, AtomEnum::CARDINAL.into())?
            .filter(|pid| *pid != 0)
        {
            return Ok(Some(pid));
        }
        return descendant_pid(connection, root, child, atom, point, depth + 1);
    }
    Ok(None)
}

/// Whether a viewable child contains a root-coordinate point.
fn child_contains_point(
    connection: &x11rb::rust_connection::RustConnection,
    root: Window,
    child: Window,
    point: (u16, u16),
) -> Result<bool, String> {
    use x11rb::protocol::xproto::MapState;

    let attributes = connection
        .get_window_attributes(child)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
    if attributes.map_state != MapState::VIEWABLE {
        return Ok(false);
    }
    let geometry = connection
        .get_geometry(child)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
    let origin = connection
        .translate_coordinates(child, root, 0, 0)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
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
) -> Result<Option<u32>, String> {
    let reply = connection
        .get_property(false, window, property, type_, 0, 1)
        .map_err(unsupported)?
        .reply()
        .map_err(unsupported)?;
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

fn intern(connection: &x11rb::rust_connection::RustConnection, name: &[u8]) -> Result<u32, String> {
    connection
        .intern_atom(false, name)
        .map_err(unsupported)?
        .reply()
        .map(|reply| reply.atom)
        .map_err(unsupported)
}

fn unsupported(error: impl std::fmt::Display) -> String {
    format!("unsupported: {error}")
}

#[cfg(test)]
mod tests {
    use super::map_pointer;

    #[test]
    fn a_frame_point_is_mapped_to_the_display_once() {
        assert_eq!(map_pointer(640, 360, (2560, 1440)), Ok((1280, 720)));
    }

    #[test]
    fn a_point_outside_the_capture_frame_is_refused() {
        assert!(map_pointer(1280, 720, (2560, 1440)).is_err());
        assert!(map_pointer(640, 721, (2560, 1440)).is_err());
    }
}
