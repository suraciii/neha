//! X11 keysym to Carbon virtual key and resolved text. Carry both so a
//! shortcut has a real keycode and text preserves the viewer's layout.
//! Virtual key values are defined by HIToolbox/Events.h.

pub(super) fn key(sym: u32) -> Result<(u16, Option<char>), String> {
    let unsupported = || format!("unsupported: X11 keysym 0x{sym:x}");
    let code = match sym {
        0xff08 => 0x33,          // Backspace
        0xff09 | 0xfe20 => 0x30, // Tab, ISO Left Tab
        0xff0d => 0x24,          // Return
        0xff1b => 0x35,          // Escape
        0xff50 => 0x73,          // Home
        0xff51 => 0x7b,          // Left
        0xff52 => 0x7e,          // Up
        0xff53 => 0x7c,          // Right
        0xff54 => 0x7d,          // Down
        0xff55 => 0x74,          // Page Up
        0xff56 => 0x79,          // Page Down
        0xff57 => 0x77,          // End
        0xffff => 0x75,          // Forward Delete
        // F1–F20
        0xffbe..=0xffd1 => [
            0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f, 0x69, 0x6b,
            0x71, 0x6a, 0x40, 0x4f, 0x50, 0x5a,
        ][(sym - 0xffbe) as usize],
        0xffe1 => 0x38,          // Left Shift
        0xffe2 => 0x3c,          // Right Shift
        0xffe3 => 0x3b,          // Left Control
        0xffe4 => 0x3e,          // Right Control
        0xffe5 => 0x39,          // Caps Lock
        0xffe7 | 0xffeb => 0x37, // Left Meta/Super → Command
        0xffe8 | 0xffec => 0x36, // Right Meta/Super → Command
        0xffe9 => 0x3a,          // Left Alt → Option
        0xffea => 0x3d,          // Right Alt → Option
        _ => {
            let scalar = match sym {
                0x20..=0x7e | 0xa0..=0xff => sym,
                0x0100_0100..=0x0110_ffff => sym - 0x0100_0000,
                _ => return Err(unsupported()),
            };
            let ch = char::from_u32(scalar).ok_or_else(unsupported)?;
            // ANSI virtual-key positions from HIToolbox/Events.h. Shifted and
            // unshifted symbols share a position. Unicode-only text uses 0.
            const BASE: &[u8; 51] = b"asdfhgzxcv\0bqwerty123465=97-80]ou[ip\nlj'k;\\,/nm.\t `";
            const SHIFT: &[u8; 51] = b"ASDFHGZXCV\0BQWERTY!@#$^%+(&_*)}OU{IP\nLJ\"K:|<?NM>\t ~";
            let code = if ch.is_ascii() {
                BASE.iter()
                    .zip(SHIFT)
                    .position(|(&a, &b)| a == ch as u8 || b == ch as u8)
                    .ok_or_else(unsupported)? as u16
            } else {
                0
            };
            return Ok((code, Some(ch)));
        }
    };
    Ok((code, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_printable_keys_shortcuts_and_special_keys() {
        for sym in 0x20..=0x7e {
            assert_eq!(key(sym).unwrap().1, char::from_u32(sym));
        }
        assert_eq!(key(b'C' as u32).unwrap(), (8, Some('C')));
        assert_eq!(key(b'?' as u32).unwrap(), (44, Some('?')));
        assert_eq!(key(0x0101_f642).unwrap().1, Some('🙂'));
        assert_eq!(key(0xffec).unwrap(), (0x36, None));
        assert_eq!(key(0xff54).unwrap(), (0x7d, None));
        assert_eq!(key(0xffc9).unwrap(), (0x6f, None));
        assert!(key(0x0100_d800).is_err());
        assert!(key(0xff00).is_err());
    }
}
