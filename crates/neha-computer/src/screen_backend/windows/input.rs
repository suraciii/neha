use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

use super::super::{frame_point, local::verify_input_pid};
use super::{check_hosted_computer, physical_pixels};
use crate::channel::ControlEvent;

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
            return Err("unsupported: desktop dimensions cannot be mapped to mouse input".into());
        }
        Ok(display)
    }

    fn absolute(&self, point: POINT) -> Result<(i32, i32), String> {
        if !(0..self.width).contains(&point.x) || !(0..self.height).contains(&point.y) {
            return Err("refused: the pointer is outside the shared primary display".into());
        }
        // Windows selects floor(absolute * extent / 65536). Round up in
        // the inverse, so the event lands on the pixel we hit-tested.
        let axis = |position, origin, extent| {
            let offset = i64::from(position) - i64::from(origin);
            (0..i64::from(extent))
                .contains(&offset)
                .then(|| ((offset * 65536 + i64::from(extent) - 1) / i64::from(extent)) as i32)
                .ok_or_else(|| "refused: display geometry changed".to_owned())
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
                .ok_or_else(|| format!("unsupported: Windows keysym {keysym:#x}"));
        }
    };
    Ok(Key::Vk(vk.0, vk.1))
}

fn key_inputs(keysym: u32, pressed: bool) -> Result<Vec<INPUT>, String> {
    let packet = |vk, scan, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags | if pressed { 0 } else { KEYEVENTF_KEYUP },
                ..Default::default()
            },
        },
    };
    Ok(match key(keysym)? {
        Key::Vk(vk, extended) => vec![packet(
            vk,
            0,
            if extended { KEYEVENTF_EXTENDEDKEY } else { 0 },
        )],
        Key::Unicode(c) => c
            .encode_utf16(&mut [0; 2])
            .iter()
            .map(|&unit| packet(0, unit, KEYEVENTF_UNICODE))
            .collect(),
    })
}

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
    check_hosted_computer().is_ok() && Display::current().is_ok() && Target::Key.pids().is_ok()
}

pub(in super::super) fn inject(event: ControlEvent) -> Result<(), String> {
    let _dpi = physical_pixels().map_err(|e| e.to_string())?;
    let (target, inputs) = match event {
        ControlEvent::Key { keysym, pressed } => (Target::Key, key_inputs(keysym, pressed)?),
        _ => {
            let display = Display::current()?;
            let point = if let ControlEvent::Pointer { x, y } = event {
                let (x, y) = frame_point(x, y, display.width as u32, display.height as u32)?;
                POINT {
                    x: x as i32,
                    y: y as i32,
                }
            } else {
                let mut point = POINT::default();
                if unsafe { GetCursorPos(&mut point) } == 0 {
                    return Err(UNKNOWN_TARGET.into());
                }
                point
            };
            let (dx, dy) = display.absolute(point)?;
            let (flags, data) = match event {
                ControlEvent::Pointer { .. } => (0, 0),
                ControlEvent::Button { button, pressed } => (
                    match (button, pressed) {
                        (1, true) => MOUSEEVENTF_LEFTDOWN,
                        (1, false) => MOUSEEVENTF_LEFTUP,
                        (2, true) => MOUSEEVENTF_MIDDLEDOWN,
                        (2, false) => MOUSEEVENTF_MIDDLEUP,
                        (3, true) => MOUSEEVENTF_RIGHTDOWN,
                        (3, false) => MOUSEEVENTF_RIGHTUP,
                        _ => return Err(format!("unsupported: Windows pointer button {button}")),
                    },
                    0,
                ),
                ControlEvent::Wheel { delta } => (
                    MOUSEEVENTF_WHEEL,
                    (-delta.clamp(-10, 10) * WHEEL_DELTA as i32) as u32,
                ),
                ControlEvent::Key { .. } => unreachable!(),
            };
            let packet = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: data,
                        dwFlags: MOUSEEVENTF_ABSOLUTE
                            | MOUSEEVENTF_VIRTUALDESK
                            | MOUSEEVENTF_MOVE
                            | flags,
                        ..Default::default()
                    },
                },
            };
            (
                Target::Pointer {
                    point,
                    display,
                    wheel: flags == MOUSEEVENTF_WHEEL,
                },
                vec![packet],
            )
        }
    };

    verify_route(
        || {
            check_hosted_computer().map_err(|e| e.to_string())?;
            target.pids()
        },
        verify_input_pid,
    )?;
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
