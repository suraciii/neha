//! Resolve the visible window or keyboard focus, then post to that PID. A
//! focus change between the two calls must never redirect input to Neha.
use std::{
    mem::MaybeUninit,
    ptr,
    sync::{LazyLock, Mutex},
};

use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType},
    dictionary::CFDictionary,
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use core_graphics::{
    display::CGDisplay,
    event::{CGEvent, CGEventFlags, CGEventType, CGMouseButton, EventField, ScrollEventUnit},
    event_source::{CGEventSource, CGEventSourceStateID},
    geometry::{CGPoint, CGRect},
    window::{CGWindowListCopyWindowInfo, kCGNullWindowID, kCGWindowListOptionOnScreenOnly},
};

use crate::{
    channel::ControlEvent,
    screen_backend::{
        InjectCancel, InjectError, InjectOutcome, frame_point, local::verify_input_pid,
    },
};

#[path = "keys.rs"]
mod keys;
#[path = "receivers.rs"]
mod receivers;
use receivers::{ProcessInstance, Receivers};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCopyAttributeValue(
        root: CFTypeRef,
        attr: CFStringRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(element: CFTypeRef, out: *mut libc::pid_t) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
}

const UNKNOWN_TARGET: &str = "the Local input target could not be verified";
const UNAVAILABLE: &str = "macOS input is unavailable";

pub(in crate::screen_backend) fn accessibility_permission() -> &'static str {
    // Both preflights are prompt-free, including on a fresh installation.
    if unsafe { AXIsProcessTrusted() && CGPreflightPostEventAccess() } {
        "granted"
    } else {
        "denied"
    }
}

struct DisplayMap {
    bounds: CGRect,
    pixels: (u32, u32),
}

impl DisplayMap {
    fn new(display: CGDisplay) -> Option<Self> {
        let mode = display.display_mode()?;
        let bounds = display.bounds();
        let mut pixels = (
            u32::try_from(mode.pixel_width()).ok()?,
            u32::try_from(mode.pixel_height()).ok()?,
        );
        let size = bounds.size;
        if pixels.0 == 0
            || pixels.1 == 0
            || pixels.0.max(pixels.1) > u32::from(u16::MAX)
            || !(size.width > 0.0 && size.height > 0.0)
        {
            return None;
        }
        // Quartz supplies oriented desktop bounds. A rotated display mode
        // may still report the panel's original width and height.
        if (pixels.0 > pixels.1) != (size.width > size.height) {
            pixels = (pixels.1, pixels.0);
        }
        Some(Self { bounds, pixels })
    }

    fn point(&self, x: u16, y: u16) -> Result<CGPoint, String> {
        let (w, h) = self.pixels;
        let (px, py) = frame_point(x, y, w, h)?;
        Ok(CGPoint::new(
            self.bounds.origin.x + f64::from(px) * self.bounds.size.width / f64::from(w),
            self.bounds.origin.y + f64::from(py) * self.bounds.size.height / f64::from(h),
        ))
    }
}

pub(super) fn capture_dimensions(display: u32) -> Option<(u32, u32)> {
    Some(DisplayMap::new(CGDisplay::new(display))?.pixels)
}

pub(in crate::screen_backend) fn control_available() -> bool {
    accessibility_permission() == "granted"
        && super::check_session().is_ok()
        && DisplayMap::new(CGDisplay::main()).is_some()
        && ax_root().is_ok()
}

fn ax_root() -> Result<CFType, String> {
    // The Create rule transfers one reference, which CFType owns until drop.
    let root = unsafe { AXUIElementCreateSystemWide() };
    if root.is_null() {
        Err(UNKNOWN_TARGET.into())
    } else {
        Ok(unsafe { CFType::wrap_under_create_rule(root) })
    }
}

fn window_at(point: CGPoint) -> Option<libc::pid_t> {
    // WindowServer returns on-screen windows front to back. A missing bound
    // makes the hit ambiguous: never skip such a window to reach one behind it.
    let raw =
        unsafe { CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID) };
    if raw.is_null() {
        return None;
    }
    // Quartz documents an owned CFArray of string-keyed window dictionaries.
    let windows: CFArray<CFDictionary<CFString, CFType>> =
        unsafe { TCFType::wrap_under_create_rule(raw) };
    let bounds_key = CFString::new("kCGWindowBounds");
    let pid_key = CFString::new("kCGWindowOwnerPID");
    for window in windows.iter() {
        let dict = window.find(&bounds_key)?.downcast::<CFDictionary>()?;
        if CGRect::from_dict_representation(&dict)?.contains(&point) {
            return window
                .find(&pid_key)?
                .downcast::<CFNumber>()?
                .to_i32()
                .filter(|pid| *pid > 0);
        }
    }
    None
}

fn focused_pid() -> Result<libc::pid_t, String> {
    let root = ax_root()?;
    let mut value = ptr::null();
    let attr = CFString::new("AXFocusedUIElement");
    let status = unsafe {
        AXUIElementCopyAttributeValue(root.as_CFTypeRef(), attr.as_concrete_TypeRef(), &mut value)
    };
    if status != 0 || value.is_null() {
        return Err(UNKNOWN_TARGET.into());
    }
    // The Copy call returns an owned CF object. Check the attribute's type
    // before passing it to an AX API expecting an element.
    let target = unsafe { CFType::wrap_under_create_rule(value) };
    let mut pid = 0;
    if target.type_of() != unsafe { AXUIElementGetTypeID() }
        || unsafe { AXUIElementGetPid(target.as_CFTypeRef(), &mut pid) } != 0
        || pid <= 0
    {
        return Err(UNKNOWN_TARGET.into());
    }
    Ok(pid)
}

// libproc supplies the process start time with microsecond precision. A PID
// by itself may refer to a different app by the time a held input is released.
fn process_instance(pid: i32) -> Result<Option<ProcessInstance>, String> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        // A short/denied libproc read alone establishes nothing. Signal zero
        // asks whether this PID exists without sending it a signal.
        if unsafe { libc::kill(pid, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return Ok(None);
        }
        return Err(UNKNOWN_TARGET.into());
    }
    // proc_pidinfo successfully wrote the entire proc_bsdinfo buffer.
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid as u32 || info.pbi_start_tvsec == 0 {
        return Err(UNKNOWN_TARGET.into());
    }
    Ok(Some(ProcessInstance {
        pid,
        started: (info.pbi_start_tvsec, info.pbi_start_tvusec),
    }))
}

// A PID-addressed CGEvent bypasses the system's HID state table. AppKit needs
// modifier flags and a distinct event type for motion while a button is down.
// The channel owns cleanup; its up events clear these encoding bits too.
#[derive(Clone, Copy, Default)]
struct QuartzState {
    modifiers: u16,
}

impl QuartzState {
    fn update(&mut self, event: &ControlEvent) {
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

    fn flags(self) -> CGEventFlags {
        use CGEventFlags as F;
        // Each bit corresponds to its keysym offset from XK_Shift_L. Keep the
        // sides distinct: releasing right Shift must preserve a held left Shift.
        let mut flags = F::empty();
        for (mask, flag) in [
            (0x003, F::CGEventFlagShift),
            (0x00c, F::CGEventFlagControl),
            (0x010, F::CGEventFlagAlphaShift),
            (0xcc0, F::CGEventFlagCommand),
            (0x300, F::CGEventFlagAlternate),
        ] {
            if self.modifiers & mask != 0 {
                flags |= flag;
            }
        }
        flags
    }
}

/// Refuses one event this backend cannot express before any target is
/// resolved. These refusals keep the control session usable.
fn validate_event(event: &ControlEvent) -> Result<(), String> {
    match event {
        ControlEvent::Key { keysym, .. } => keys::key(*keysym).map(|_| ()),
        ControlEvent::Button { button, .. } if !(1..=3).contains(button) => {
            Err(format!("mouse button {button}"))
        }
        ControlEvent::Text { text } => {
            for character in text.chars() {
                match character {
                    '\n' => {
                        keys::key(0xff0d)?;
                    }
                    '\t' => {
                        keys::key(0xff09)?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(in crate::screen_backend) fn inject(
    event: ControlEvent,
    cancel: &InjectCancel,
) -> Result<InjectOutcome, InjectError> {
    if cancel.is_cancelled() {
        return Ok(InjectOutcome::Cancelled);
    }
    validate_event(&event).map_err(InjectError::Unsupported)?;
    // An out-of-range pointer names a point the captured display does not have:
    // refusing that one event keeps the control session alive instead of
    // ending it as if the input target were compromised.
    if pointer_is_out_of_bounds(&event) {
        return Err(InjectError::Unsupported(
            "pointer is outside the captured screen".to_owned(),
        ));
    }
    inject_validated(event, cancel).map_err(InjectError::Protected)
}

fn pointer_is_out_of_bounds(event: &ControlEvent) -> bool {
    let ControlEvent::Pointer { x, y } = event else {
        return false;
    };
    let Some(display) = DisplayMap::new(CGDisplay::main()) else {
        return false;
    };
    frame_point(*x, *y, display.pixels.0, display.pixels.1).is_err()
}

fn inject_validated(event: ControlEvent, cancel: &InjectCancel) -> Result<InjectOutcome, String> {
    // Local has one physical screen and one active controller across all Bots.
    static STATE: LazyLock<Mutex<(QuartzState, Receivers)>> = LazyLock::new(Default::default);
    let mut locked = STATE.lock().map_err(|_| UNAVAILABLE)?;
    let (current, receivers) = &mut *locked;
    let mut next = *current;
    next.update(&event);
    let is_text = matches!(&event, ControlEvent::Text { .. });
    let prepared = prepare(&event, next, receivers.drag_button(), cancel);
    let ready = prepared.as_ref().map_err(String::as_str);
    let release = matches!(
        &event,
        ControlEvent::Key { pressed: false, .. } | ControlEvent::Button { pressed: false, .. }
    );
    let mut posted_any = false;
    let result = receivers.deliver(
        event,
        || ready?.current_receiver(),
        |recipient| {
            recipient.deliver_if_live(
                release,
                process_instance,
                || {
                    ready?;
                    verify_input_pid(recipient.pid as u32)?;
                    super::check_session().map_err(|e| e.to_string())
                },
                || ready?.post_to(recipient, is_text, cancel, &mut posted_any),
            )
        },
    );
    // Evict a released modifier even if the focus moved to a protected window
    // or the owner revoked TCC. It must not contaminate the next controller.
    if result.is_ok() || release {
        *current = next;
    }
    result.map(|()| {
        if cancel.is_cancelled() && !posted_any {
            InjectOutcome::Cancelled
        } else {
            InjectOutcome::Applied
        }
    })
}

struct Prepared {
    events: Vec<CGEvent>,
    display: DisplayMap,
    point: Option<CGPoint>,
    warp: bool,
}

impl Prepared {
    fn current_receiver(&self) -> Result<ProcessInstance, String> {
        let pid = match self.point {
            Some(p) if self.display.bounds.contains(&p) => window_at(p).ok_or(UNKNOWN_TARGET)?,
            Some(_) => return Err("pointer is outside the captured display".into()),
            None => focused_pid()?,
        };
        process_instance(pid)?.ok_or_else(|| UNKNOWN_TARGET.into())
    }

    fn post_to(
        &self,
        recipient: ProcessInstance,
        paired: bool,
        cancel: &InjectCancel,
        posted: &mut bool,
    ) -> Result<(), String> {
        if self.warp
            && !cancel.is_cancelled()
            && let Some(point) = self.point
        {
            CGDisplay::warp_mouse_cursor_position(point).map_err(|_| UNAVAILABLE)?;
        }
        let any = crate::screen_backend::post_cancellable_events(
            &self.events,
            paired,
            || cancel.is_cancelled(),
            |event| event.post_to_pid(recipient.pid),
        );
        if any {
            *posted = true;
        }
        Ok(())
    }
}

/// The most UTF-16 code units one keyboard event carries.
///
/// `CGEventKeyboardSetUnicodeString` is documented for short strings; twenty
/// units per event keeps a long submission reliable.
const TEXT_EVENT_UNITS: usize = 20;

/// Builds the keyboard events that type one submitted text.
///
/// A run of ordinary characters travels as one keyboard event with keycode 0
/// and the UTF-16 units attached, at most [`TEXT_EVENT_UNITS`] per event, and a
/// matching key-up event without a string. A surrogate pair is never split
/// across events even though it is two units. Newline and tab become real
/// Return and Tab key downs and ups so forms submit and lines break as they do
/// from a keyboard.
fn text_events(
    source: &CGEventSource,
    text: &str,
    cancel: &InjectCancel,
) -> Result<Vec<CGEvent>, String> {
    let mut events = Vec::new();
    let mut units: Vec<u16> = Vec::with_capacity(TEXT_EVENT_UNITS);
    let flush = |units: &mut Vec<u16>, events: &mut Vec<CGEvent>| -> Result<(), String> {
        if units.is_empty() {
            return Ok(());
        }
        let down =
            CGEvent::new_keyboard_event(source.clone(), 0, true).map_err(|()| UNAVAILABLE)?;
        down.set_string_from_utf16_unchecked(units);
        let up = CGEvent::new_keyboard_event(source.clone(), 0, false).map_err(|()| UNAVAILABLE)?;
        events.push(down);
        events.push(up);
        units.clear();
        Ok(())
    };
    for character in text.chars() {
        if cancel.is_cancelled() {
            break;
        }
        match character {
            '\n' | '\t' => {
                flush(&mut units, &mut events)?;
                let symbol = if character == '\n' { 0xff0d } else { 0xff09 };
                let (code, _) = keys::key(symbol)?;
                for down in [true, false] {
                    events.push(
                        CGEvent::new_keyboard_event(source.clone(), code, down)
                            .map_err(|()| UNAVAILABLE)?,
                    );
                }
            }
            _ => {
                let mut encoded = [0u16; 2];
                let encoded = character.encode_utf16(&mut encoded);
                if units.len() + encoded.len() > TEXT_EVENT_UNITS {
                    flush(&mut units, &mut events)?;
                }
                units.extend_from_slice(encoded);
            }
        }
    }
    flush(&mut units, &mut events)?;
    Ok(events)
}

fn prepare(
    input: &ControlEvent,
    state: QuartzState,
    drag_button: Option<u8>,
    cancel: &InjectCancel,
) -> Result<Prepared, String> {
    if accessibility_permission() != "granted" {
        return Err("accessibility: denied".into());
    }
    super::check_session().map_err(|e| e.to_string())?;
    let display =
        DisplayMap::new(CGDisplay::main()).ok_or("primary display mapping unavailable")?;
    let source =
        CGEventSource::new(CGEventSourceStateID::CombinedSessionState).map_err(|()| UNAVAILABLE)?;
    let cursor = || {
        CGEvent::new(source.clone())
            .map(|e| e.location())
            .map_err(|()| UNAVAILABLE)
    };
    let (events, point, warp) = match input {
        ControlEvent::Key { keysym, pressed } => {
            let (code, ch) = keys::key(*keysym)?;
            let key =
                CGEvent::new_keyboard_event(source, code, *pressed).map_err(|()| UNAVAILABLE)?;
            if (0xffe1..=0xffec).contains(keysym) {
                key.set_type(CGEventType::FlagsChanged);
            } else if let Some(ch) = ch {
                key.set_string_from_utf16_unchecked(ch.encode_utf16(&mut [0; 2]));
            }
            (vec![key], None, false)
        }
        ControlEvent::Pointer { x, y } => {
            let point = display.point(*x, *y)?;
            let (kind, button) = match drag_button {
                Some(1) => (CGEventType::LeftMouseDragged, CGMouseButton::Left),
                Some(2) => (CGEventType::OtherMouseDragged, CGMouseButton::Center),
                Some(3) => (CGEventType::RightMouseDragged, CGMouseButton::Right),
                _ => (CGEventType::MouseMoved, CGMouseButton::Left),
            };
            let motion =
                CGEvent::new_mouse_event(source, kind, point, button).map_err(|()| UNAVAILABLE)?;
            (vec![motion], Some(point), true)
        }
        ControlEvent::Button { button, pressed } => {
            use CGEventType::*;
            let (button, down, up) = match *button {
                1 => (CGMouseButton::Left, LeftMouseDown, LeftMouseUp),
                2 => (CGMouseButton::Center, OtherMouseDown, OtherMouseUp),
                3 => (CGMouseButton::Right, RightMouseDown, RightMouseUp),
                other => return Err(format!("mouse button {other}")),
            };
            let point = cursor()?;
            let click =
                CGEvent::new_mouse_event(source, if *pressed { down } else { up }, point, button)
                    .map_err(|()| UNAVAILABLE)?;
            click.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, 1);
            (vec![click], Some(point), false)
        }
        ControlEvent::Wheel { delta, dx } => {
            let scroll = CGEvent::new_scroll_event(
                source,
                ScrollEventUnit::LINE,
                2,
                -(*delta).clamp(-10, 10),
                -(*dx).clamp(-10, 10),
                0,
            )
            .map_err(|()| UNAVAILABLE)?;
            let point = scroll.location();
            (vec![scroll], Some(point), false)
        }
        ControlEvent::Text { text } => {
            let events = text_events(&source, text, cancel)?;
            (events, None, false)
        }
    };
    // Literal text never carries the viewer's held modifiers: a Cmd or Ctrl
    // left down would turn typed characters into system shortcuts and mangle
    // passwords and CJK input. Shortcuts and pointer events keep the state.
    let flags = if matches!(input, ControlEvent::Text { .. }) {
        CGEventFlags::CGEventFlagNull
    } else {
        state.flags()
    };
    for event in &events {
        event.set_flags(flags);
    }
    Ok(Prepared {
        events,
        display,
        point,
        warp,
    })
}
