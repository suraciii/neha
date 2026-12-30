// FFI: Win32 `SendInput`, display metrics, and `INPUT` union fields.
#![allow(unsafe_code)]

use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

use super::super::{frame_point, local::verify_input_pid};
use super::{check_desktop, physical_pixels};
use crate::screen_backend::{InjectCancel, InjectError, InjectOutcome};
use neha_computer::channel::ControlEvent;

const UNKNOWN_TARGET: &str = "refused: the input target cannot be verified";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Display {
    width: i32,
    height: i32,
    left: i32,
    top: i32,
    virtual_width: i32,
    virtual_height: i32,
}

impl Display {
    fn current() -> Result<Self, String> {
        let display = unsafe {
            Self {
                width: GetSystemMetrics(SM_CXSCREEN),
                height: GetSystemMetrics(SM_CYSCREEN),
                left: GetSystemMetrics(SM_XVIRTUALSCREEN),
                top: GetSystemMetrics(SM_YVIRTUALSCREEN),
                virtual_width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
                virtual_height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        };
        // SendInput provides exactly 65536 absolute positions per axis.
        if display.width <= 0
            || display.height <= 0
            || !(1..=65536).contains(&display.virtual_width)
            || !(1..=65536).contains(&display.virtual_height)
        {
            return Err("desktop dimensions cannot be mapped to mouse input".into());
        }
        Ok(display)
    }

    fn absolute(&self, point: POINT) -> Result<(i32, i32), InjectError> {
        if !(0..self.width).contains(&point.x) || !(0..self.height).contains(&point.y) {
            return Err(InjectError::Unsupported(
                "the pointer is outside the shared primary display".to_owned(),
            ));
        }
        // Windows selects floor(absolute * extent / 65536). Round up in
        // the inverse, so the event lands on the pixel we hit-tested.
        let axis = |position, origin, extent| {
            let offset = i64::from(position) - i64::from(origin);
            (0..i64::from(extent))
                .contains(&offset)
                .then(|| ((offset * 65536 + i64::from(extent) - 1) / i64::from(extent)) as i32)
                .ok_or_else(|| InjectError::Protected("display geometry changed".to_owned()))
        };
        Ok((
            axis(point.x, self.left, self.virtual_width)?,
            axis(point.y, self.top, self.virtual_height)?,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Vk(u16, bool), // virtual key, extended flag
    Unicode(char),
}

fn key(keysym: u32) -> Result<Key, String> {
    let vk = match keysym {
        0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a => {
            (u16::from((keysym as u8).to_ascii_uppercase()), false)
        }
        0x20 => (VK_SPACE, false),
        0xff08 => (VK_BACK, false),
        0xff09 => (VK_TAB, false),
        0xff0d => (VK_RETURN, false),
        0xff1b => (VK_ESCAPE, false),
        0xff50 => (VK_HOME, true),
        0xff51 => (VK_LEFT, true),
        0xff52 => (VK_UP, true),
        0xff53 => (VK_RIGHT, true),
        0xff54 => (VK_DOWN, true),
        0xff55 => (VK_PRIOR, true),
        0xff56 => (VK_NEXT, true),
        0xff57 => (VK_END, true),
        0xff63 => (VK_INSERT, true),
        0xffff => (VK_DELETE, true),
        0xffbe..=0xffd5 => (VK_F1 + (keysym - 0xffbe) as u16, false),
        0xffe1 => (VK_LSHIFT, false),
        0xffe2 => (VK_RSHIFT, false),
        0xffe3 => (VK_LCONTROL, false),
        0xffe4 => (VK_RCONTROL, true),
        0xffe5 => (VK_CAPITAL, false),
        0xffe9 => (VK_LMENU, false),
        0xffea => (VK_RMENU, true),
        0xffeb | 0xffe7 => (VK_LWIN, true),
        0xffec | 0xffe8 => (VK_RWIN, true),
        _ => {
            let scalar = match keysym {
                0x21..=0x7e | 0xa0..=0xff => Some(keysym),
                0x01000100..=0x0110ffff => Some(keysym - 0x01000000),
                _ => None,
            };
            return scalar
                .and_then(char::from_u32)
                .map(Key::Unicode)
                .ok_or_else(|| format!("Windows keysym {keysym:#x}"));
        }
    };
    Ok(Key::Vk(vk.0, vk.1))
}

/// Builds one keyboard packet; a release adds `KEYEVENTF_KEYUP`.
fn keyboard_packet(vk: u16, scan: u16, flags: u32, pressed: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags | if pressed { 0 } else { KEYEVENTF_KEYUP },
                ..Default::default()
            },
        },
    }
}

/// Builds one mouse packet with the absolute position already mapped.
fn mouse_packet(dx: i32, dy: i32, flags: u32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE | flags,
                ..Default::default()
            },
        },
    }
}

fn key_inputs(keysym: u32, pressed: bool) -> Result<Vec<INPUT>, String> {
    Ok(match key(keysym)? {
        Key::Vk(vk, extended) => vec![keyboard_packet(
            vk,
            0,
            if extended { KEYEVENTF_EXTENDEDKEY } else { 0 },
            pressed,
        )],
        Key::Unicode(c) => {
            let mut units = [0; 2];
            c.encode_utf16(&mut units)
                .iter()
                .map(|&unit| keyboard_packet(0, unit, KEYEVENTF_UNICODE, pressed))
                .collect()
        }
    })
}

/// The keyboard inputs one submitted character types.
///
/// Every UTF-16 code unit becomes a `KEYEVENTF_UNICODE` down and up pair, and
/// newline and tab use the real Return and Tab keys. A non-BMP character is
/// two UTF-16 units and therefore four packets that must stay together.
fn char_inputs(character: char) -> Vec<INPUT> {
    match character {
        '\n' => vec![
            keyboard_packet(VK_RETURN, 0, 0, true),
            keyboard_packet(VK_RETURN, 0, 0, false),
        ],
        '\t' => vec![
            keyboard_packet(VK_TAB, 0, 0, true),
            keyboard_packet(VK_TAB, 0, 0, false),
        ],
        _ => {
            let mut units = [0; 2];
            let mut inputs = Vec::with_capacity(4);
            for &unit in character.encode_utf16(&mut units).iter() {
                inputs.push(keyboard_packet(0, unit, KEYEVENTF_UNICODE, true));
                inputs.push(keyboard_packet(0, unit, KEYEVENTF_UNICODE, false));
            }
            inputs
        }
    }
}

/// The keyboard inputs one submitted text types, in order.
#[cfg(test)]
fn text_inputs(text: &str) -> Vec<INPUT> {
    text.chars().flat_map(char_inputs).collect()
}

/// Splits submitted text into `SendInput` batches of complete characters.
///
/// Each batch fits [`TEXT_INPUT_BATCH`] and is cut only between characters, so
/// the two UTF-16 units of a non-BMP character always share one batch and one
/// key event sequence. Empty text yields no batch; the caller still checks the
/// route once.
fn text_batches(text: &str) -> Vec<Vec<INPUT>> {
    let mut batches = Vec::new();
    let mut current: Vec<INPUT> = Vec::new();
    for character in text.chars() {
        let inputs = char_inputs(character);
        if !current.is_empty() && current.len() + inputs.len() > TEXT_INPUT_BATCH {
            batches.push(std::mem::take(&mut current));
        }
        current.extend(inputs);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// The mouse packets for one two-axis wheel event.
///
/// Each non-zero axis is its own packet: vertical turns use `MOUSEEVENTF_WHEEL`
/// with the sign that makes positive `delta` scroll down, and horizontal turns
/// use `MOUSEEVENTF_HWHEEL` with positive `dx` scrolling right. Both axes are
/// capped at ten steps.
fn wheel_inputs(delta: i32, dx: i32, position: (i32, i32)) -> Vec<INPUT> {
    let (x, y) = position;
    let mut inputs = Vec::new();
    if delta != 0 {
        let data = (-delta.clamp(-10, 10) * WHEEL_DELTA as i32) as u32;
        inputs.push(mouse_packet(x, y, MOUSEEVENTF_WHEEL, data));
    }
    if dx != 0 {
        let data = (dx.clamp(-10, 10) * WHEEL_DELTA as i32) as u32;
        inputs.push(mouse_packet(x, y, MOUSEEVENTF_HWHEEL, data));
    }
    inputs
}

/// The most keyboard packets one `SendInput` call carries for text.
///
/// Even, and every character contributes an even number of packets, so a
/// batch boundary falls between a down/up pair or between characters, never
/// inside one key's pair. The route and desktop are checked again before every
/// batch, and a refused batch stops the rest of the text.
const TEXT_INPUT_BATCH: usize = 128;

// The mouse may be captured by a dragging window. Wheel input can also be
// routed to the focused app according to the user's scroll settings.
#[derive(Clone, Copy)]
enum Target {
    Key,
    Pointer {
        point: POINT,
        display: Display,
        wheel: bool,
    },
}

impl Target {
    fn pids(self) -> Result<Vec<u32>, String> {
        unsafe {
            let mut gui = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(0, &mut gui) == 0 {
                return Err(UNKNOWN_TARGET.into());
            }
            let mut pids = Vec::new();
            let mut add = |window: HWND| -> Result<(), String> {
                let mut pid = 0;
                if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
                    return Err(UNKNOWN_TARGET.into());
                }
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
                Ok(())
            };
            if let Self::Pointer { point, display, .. } = self {
                let mut clip = RECT::default();
                if display != Display::current()?
                    || GetClipCursor(&mut clip) == 0
                    || !(clip.left..clip.right).contains(&point.x)
                    || !(clip.top..clip.bottom).contains(&point.y)
                {
                    return Err(UNKNOWN_TARGET.into());
                }
                add(WindowFromPoint(point))?;
                if !gui.hwndCapture.is_null() {
                    add(gui.hwndCapture)?;
                }
            }
            if matches!(self, Self::Key | Self::Pointer { wheel: true, .. }) {
                add(GetForegroundWindow())?;
                if !gui.hwndFocus.is_null() {
                    add(gui.hwndFocus)?;
                }
            }
            if !gui.hwndMenuOwner.is_null() {
                add(gui.hwndMenuOwner)?;
            }
            Ok(pids)
        }
    }
}

pub(in super::super) fn control_available() -> bool {
    let Ok(_dpi) = physical_pixels() else {
        return false;
    };
    check_desktop().is_ok() && Display::current().is_ok() && Target::Key.pids().is_ok()
}

pub(in super::super) fn inject(
    event: ControlEvent,
    cancel: &InjectCancel,
) -> Result<InjectOutcome, InjectError> {
    if cancel.is_cancelled() {
        return Ok(InjectOutcome::Cancelled);
    }
    let _dpi = physical_pixels().map_err(|error| InjectError::Protected(error.to_string()))?;
    if let ControlEvent::Text { text } = &event {
        let check_route = || {
            verify_route(
                || {
                    check_desktop().map_err(|error| error.to_string())?;
                    Target::Key.pids()
                },
                verify_input_pid,
            )
        };
        return send_text(text, cancel, check_route, send_inputs).map_err(InjectError::Protected);
    }
    let (target, inputs) = match &event {
        ControlEvent::Key { keysym, pressed } => (
            Target::Key,
            key_inputs(*keysym, *pressed).map_err(InjectError::Unsupported)?,
        ),
        other => {
            // Without the current display geometry this cannot tell whether a
            // pointer target is on the verified screen, so it fails closed.
            let display = Display::current().map_err(InjectError::Protected)?;
            let point = match other {
                ControlEvent::Pointer { x, y } => {
                    let (x, y) = frame_point(*x, *y, display.width as u32, display.height as u32)
                        .map_err(InjectError::Unsupported)?;
                    POINT {
                        x: x as i32,
                        y: y as i32,
                    }
                }
                ControlEvent::Button { .. } | ControlEvent::Wheel { .. } => {
                    let mut point = POINT::default();
                    if unsafe { GetCursorPos(&mut point) } == 0 {
                        return Err(InjectError::Protected(UNKNOWN_TARGET.to_owned()));
                    }
                    point
                }
                ControlEvent::Key { .. } | ControlEvent::Text { .. } => unreachable!(),
            };
            let position = display.absolute(point)?;
            let (wheel, inputs) = match other {
                ControlEvent::Pointer { .. } => {
                    (false, vec![mouse_packet(position.0, position.1, 0, 0)])
                }
                ControlEvent::Button { button, pressed } => {
                    let flags = match (*button, *pressed) {
                        (1, true) => MOUSEEVENTF_LEFTDOWN,
                        (1, false) => MOUSEEVENTF_LEFTUP,
                        (2, true) => MOUSEEVENTF_MIDDLEDOWN,
                        (2, false) => MOUSEEVENTF_MIDDLEUP,
                        (3, true) => MOUSEEVENTF_RIGHTDOWN,
                        (3, false) => MOUSEEVENTF_RIGHTUP,
                        _ => {
                            return Err(InjectError::Unsupported(format!(
                                "Windows pointer button {button}"
                            )));
                        }
                    };
                    (false, vec![mouse_packet(position.0, position.1, flags, 0)])
                }
                ControlEvent::Wheel { delta, dx } => (true, wheel_inputs(*delta, *dx, position)),
                ControlEvent::Key { .. } | ControlEvent::Text { .. } => unreachable!(),
            };
            (
                Target::Pointer {
                    point,
                    display,
                    wheel,
                },
                inputs,
            )
        }
    };

    let check_route = || {
        verify_route(
            || {
                check_desktop().map_err(|e| e.to_string())?;
                target.pids()
            },
            verify_input_pid,
        )
    };
    check_route().map_err(InjectError::Protected)?;
    if cancel.is_cancelled() {
        return Ok(InjectOutcome::Cancelled);
    }
    send_inputs(&inputs)
        .map(|()| InjectOutcome::Applied)
        .map_err(InjectError::Protected)
}

/// Sends one batch of input events and refuses a partial acceptance.
fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        return Err(
            "refused: Windows did not accept the input (check desktop and integrity level)".into(),
        );
    }
    Ok(())
}

/// Sends submitted text in bounded batches so a long submission fits
/// `SendInput`'s per-call budget.
fn send_text(
    text: &str,
    cancel: &InjectCancel,
    mut verify: impl FnMut() -> Result<(), String>,
    send: impl FnMut(&[INPUT]) -> Result<(), String>,
) -> Result<InjectOutcome, String> {
    if cancel.is_cancelled() {
        return Ok(InjectOutcome::Cancelled);
    }
    let batches = text_batches(text);
    if batches.is_empty() {
        verify()?;
        return Ok(InjectOutcome::Applied);
    }
    let sent = send_text_batches(&batches, cancel, verify, send)?;
    Ok(if sent || !cancel.is_cancelled() {
        InjectOutcome::Applied
    } else {
        InjectOutcome::Cancelled
    })
}

/// Sends text batches, checking the desktop and route before each one.
///
/// A long submission is several `SendInput` calls; focus and the process tree
/// can change between them. The first refusal stops every later batch.
fn send_text_batches(
    batches: &[Vec<INPUT>],
    cancel: &InjectCancel,
    mut verify: impl FnMut() -> Result<(), String>,
    mut send: impl FnMut(&[INPUT]) -> Result<(), String>,
) -> Result<bool, String> {
    let mut sent = false;
    for batch in batches {
        if cancel.is_cancelled() {
            break;
        }
        verify()?;
        if cancel.is_cancelled() {
            break;
        }
        send(batch)?;
        sent = true;
    }
    Ok(sent)
}

// Taking the process snapshot can be slow. Recheck the current route just
// before insertion, including when cleaning up a held key or button.
fn verify_route(
    mut route: impl FnMut() -> Result<Vec<u32>, String>,
    verify_pid: impl Fn(u32) -> Result<(), String>,
) -> Result<(), String> {
    let pids = route()?;
    for &pid in &pids {
        verify_pid(pid)?;
    }
    if route()? != pids {
        return Err(UNKNOWN_TARGET.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_protected_capture_or_focus_change_refuses_the_event() {
        let user = 10;
        let neha = 20;
        let verify = |pid| {
            if pid == neha {
                Err("protected".to_owned())
            } else {
                Ok(())
            }
        };
        assert!(verify_route(|| Ok(vec![user]), verify).is_ok());
        assert!(verify_route(|| Ok(vec![user, neha]), verify).is_err());
        let mut routing = [vec![user], vec![neha]].into_iter();
        assert!(verify_route(|| Ok(routing.next().unwrap()), verify).is_err());
    }

    #[test]
    fn shortcuts_use_virtual_keys_and_text_uses_utf16_packets() {
        for (sym, vk, flags) in [
            (0x63, VK_C, 0),
            (0xffe4, VK_RCONTROL, KEYEVENTF_EXTENDEDKEY),
            (0xff51, VK_LEFT, KEYEVENTF_EXTENDEDKEY),
            (0xffc9, VK_F12, 0),
        ] {
            let input = key_inputs(sym, false).unwrap();
            let ki = unsafe { input[0].Anonymous.ki };
            assert_eq!((ki.wVk, ki.dwFlags), (vk, flags | KEYEVENTF_KEYUP));
        }
        for (sym, units) in [(0x3f, vec![0x3f]), (0x0101f600, vec![0xd83d, 0xde00])] {
            let input = key_inputs(sym, true).unwrap();
            assert_eq!(
                input
                    .into_iter()
                    .map(|i| unsafe {
                        let k = i.Anonymous.ki;
                        assert_eq!(k.dwFlags, KEYEVENTF_UNICODE);
                        k.wScan
                    })
                    .collect::<Vec<_>>(),
                units
            );
        }
        assert!(key_inputs(0xff00, true).is_err());
        assert!(key_inputs(0x0100d800, false).is_err());
    }

    #[test]
    fn submitted_text_pairs_unicode_units_and_names_return_and_tab() {
        let inputs = text_inputs("a\n\t🙂");
        let key = |index: usize| unsafe {
            let ki = inputs[index].Anonymous.ki;
            (ki.wVk, ki.wScan, ki.dwFlags)
        };
        assert_eq!(key(0), (0, u16::from(b'a'), KEYEVENTF_UNICODE));
        assert_eq!(
            key(1),
            (0, u16::from(b'a'), KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)
        );
        assert_eq!(key(2), (VK_RETURN, 0, 0));
        assert_eq!(key(3), (VK_RETURN, 0, KEYEVENTF_KEYUP));
        assert_eq!(key(4), (VK_TAB, 0, 0));
        assert_eq!(key(5), (VK_TAB, 0, KEYEVENTF_KEYUP));
        // A surrogate pair is two UTF-16 units, each with its own pair.
        assert_eq!(key(6), (0, 0xd83d, KEYEVENTF_UNICODE));
        assert_eq!(key(7), (0, 0xd83d, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        assert_eq!(key(8), (0, 0xde42, KEYEVENTF_UNICODE));
        assert_eq!(key(9), (0, 0xde42, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }

    #[test]
    fn wheel_axes_are_separate_capped_packets() {
        let inputs = wheel_inputs(-12, 3, (10, 20));
        assert_eq!(inputs.len(), 2);
        let wheel = |index: usize| unsafe { inputs[index].Anonymous.mi };
        let vertical = wheel(0);
        assert_eq!((vertical.dx, vertical.dy), (10, 20));
        assert_eq!(vertical.dwFlags & MOUSEEVENTF_WHEEL, MOUSEEVENTF_WHEEL);
        assert_eq!(vertical.mouseData as i32, 10 * WHEEL_DELTA as i32);
        let horizontal = wheel(1);
        assert_eq!(horizontal.dwFlags & MOUSEEVENTF_HWHEEL, MOUSEEVENTF_HWHEEL);
        assert_eq!(horizontal.mouseData as i32, 3 * WHEEL_DELTA as i32);
        assert!(wheel_inputs(0, 0, (10, 20)).is_empty());
    }

    #[test]
    fn every_text_batch_rechecks_the_route_and_stops_after_a_refusal() {
        // 200 ASCII characters are 400 packets: three full batches of 64
        // characters and a last one of 8.
        let batches = text_batches(&"a".repeat(200));
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![128, 128, 128, 16]
        );
        let total: usize = batches.iter().map(Vec::len).sum();
        assert_eq!(total, 400);

        let mut verified = 0;
        let mut sent = Vec::new();
        let cancel = InjectCancel::new();
        let refused = send_text_batches(
            &batches,
            &cancel,
            || {
                verified += 1;
                if verified == 3 {
                    Err("refused: the input target changed".to_owned())
                } else {
                    Ok(())
                }
            },
            |batch| {
                sent.push(batch.len());
                Ok(())
            },
        );
        assert!(refused.is_err());
        assert_eq!(verified, 3, "each batch is checked before it is sent");
        assert_eq!(
            sent,
            [TEXT_INPUT_BATCH, TEXT_INPUT_BATCH],
            "batches after a refused check are not sent"
        );

        let mut verified = 0;
        let mut sent = 0;
        send_text_batches(
            &batches,
            &cancel,
            || {
                verified += 1;
                Ok(())
            },
            |batch| {
                sent += batch.len();
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(verified, 4);
        assert_eq!(sent, total);

        // Empty text still checks the route once and sends nothing.
        let mut verified = 0;
        let cancel = InjectCancel::new();
        send_text(
            "",
            &cancel,
            || {
                verified += 1;
                Ok(())
            },
            |_| panic!("empty text sends no batch"),
        )
        .unwrap();
        assert_eq!(verified, 1);

        // Cancellation between batches stops the rest of the text.
        let cancel = InjectCancel::new();
        let mut sent = 0;
        let sent_any = send_text_batches(
            &batches,
            &cancel,
            || Ok(()),
            |batch| {
                sent += 1;
                if sent == 1 {
                    cancel.cancel();
                }
                assert!(batch.len() <= TEXT_INPUT_BATCH);
                Ok(())
            },
        )
        .unwrap();
        assert!(sent_any, "the first batch was sent");
        assert_eq!(sent, 1, "cancellation stops every later batch");

        // A cancelled text sends nothing at all and reports Cancelled.
        let cancel = InjectCancel::new();
        cancel.cancel();
        let mut verified = 0;
        let outcome = send_text(
            &"a".repeat(200),
            &cancel,
            || {
                verified += 1;
                Ok(())
            },
            |_| panic!("a cancelled text sends no batch"),
        )
        .unwrap();
        assert_eq!(outcome, InjectOutcome::Cancelled);
        assert_eq!(verified, 0);
    }

    #[test]
    fn a_batch_never_splits_a_surrogate_pair() {
        // 63 ASCII characters fill 126 of 128 packets. The 64th character is
        // an Emoji whose four packets must stay together, so it starts the
        // next batch instead of being cut after its high surrogate.
        let mut text = "a".repeat(63);
        text.push('🙂');
        let batches = text_batches(&text);
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![126, 4]
        );
        let emoji = batches.last().expect("the emoji batch exists");
        let units: Vec<u16> = emoji
            .iter()
            .map(|input| unsafe { input.Anonymous.ki.wScan })
            .collect();
        assert_eq!(units, vec![0xd83d, 0xd83d, 0xde42, 0xde42]);
        assert_eq!(text_inputs(&text).len(), 130);

        // A full batch of 64 ASCII characters still fits, and the next
        // character is not cut into it.
        let mut boundary = "b".repeat(64);
        boundary.push('🙂');
        let batches = text_batches(&boundary);
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![128, 4]
        );
    }

    #[test]
    fn absolute_motion_lands_on_the_hit_tested_primary_pixel() {
        let display = Display {
            width: 1920,
            height: 1080,
            left: -2560,
            top: -347,
            virtual_width: 4480,
            virtual_height: 1440,
        };
        for (x, y) in [(0, 0), (27, 62), (1919, 1079)] {
            let (dx, dy) = display.absolute(POINT { x, y }).unwrap();
            assert_eq!((dx * 4480 / 65536 - 2560, dy * 1440 / 65536 - 347), (x, y));
        }
        assert!(display.absolute(POINT { x: -1, y: 10 }).is_err());
        let wide = Display {
            left: 0,
            virtual_width: 65535,
            ..display
        };
        let (dx, _) = wide.absolute(POINT { x: 1, y: 0 }).unwrap();
        assert_eq!(i64::from(dx) * 65535 / 65536, 1);
    }
}
