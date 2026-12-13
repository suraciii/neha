//! The screen a Bot sees and touches.
//!
//! A Bot works from a JPEG of its desktop and answers with coordinates in that
//! picture. This module owns both directions: it reads the desktop's pixels
//! ([`ScreenDriver::picture`]) and injects the pointer's motion and buttons
//! ([`ScreenDriver::pointer`]). One place holds the mapping between a
//! picture's coordinates and the display's, so the click a Bot asks for lands
//! where it saw the thing.
//!
//! The screen this drives is the view-only VNC desktop from [`crate::screen`]:
//! its server accepts no input at all, so every key and click a Bot makes is
//! one it asked for through an action, recorded and approved like any other.

use serde::{Deserialize, Serialize};

use crate::channel::ControlEvent;
use crate::picture::Picture;
#[cfg(target_os = "linux")]
use x11rb::connection::Connection as _;

use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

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
    },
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
    AppWindows,
    /// Reads the accessibility tree of one window from the inventory.
    AppSnapshot { window: String },
    /// Invokes one control from the Bot's latest window snapshot.
    AppClick { target: String },
    /// Types into one control from the Bot's latest snapshot.
    AppType { target: String, text: String },
    /// Types a Vault secret into one control from the Bot's latest snapshot
    /// without echoing its text or length.
    AppTypeSecret { target: String, text: String },
    /// Replaces the value of a target control.
    AppSetValue { target: String, value: String },
    /// Scrolls a target control in its own window.
    AppScroll {
        target: String,
        direction: ScrollDirection,
        amount: u8,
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
        text: String,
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
}

impl std::fmt::Debug for ScreenCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AppWindows => f.write_str("AppWindows"),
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
            Self::AppTypeSecret { target, .. } => f
                .debug_struct("AppTypeSecret")
                .field("target", target)
                .field("text", &"[redacted]")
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
            Self::AppWindows
                | Self::AppSnapshot { .. }
                | Self::AppClick { .. }
                | Self::AppType { .. }
                | Self::AppTypeSecret { .. }
                | Self::AppSetValue { .. }
                | Self::AppScroll { .. }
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
        matches!(
            self,
            Self::Pointer { .. }
                | Self::Type { .. }
                | Self::TypeSecret { .. }
                | Self::Key { .. }
                | Self::AppClick { .. }
                | Self::AppType { .. }
                | Self::AppTypeSecret { .. }
                | Self::AppSetValue { .. }
                | Self::AppScroll { .. }
        )
    }
}

/// Why a screen action did not run.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    /// This machine has no X server to drive.
    #[error("this Computer has no screen: {0}")]
    Unavailable(String),
    /// The X server is available, but no usable window appeared in time.
    #[error("{0}")]
    WindowNotReady(String),
    /// The X server refused a request.
    #[error("the screen refused the action: {0}")]
    Refused(String),
    /// The picture could not be made.
    #[error(transparent)]
    Picture(#[from] crate::picture::PictureError),
}

/// One string's keycodes, and the spare keycodes borrowed to type it.
#[cfg(target_os = "linux")]
struct Keyboard {
    /// The keycode of each character, in order.
    keycodes: Vec<u8>,
    /// The spare keycodes this string borrowed; only these were remapped.
    borrowed: Vec<u8>,
}

/// The keys and pointer buttons a viewer holds down on one screen.
///
/// The Computer tracks every press it injects, so a screen that is given back
/// — released, expired, moved, or ended with its session — can put up what is
/// still down. Without that, an interrupted client would leave the desktop
/// holding a modifier or a button, and the Bot's next action would become part
/// of a chord the User began.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HeldInput {
    /// The keysyms currently held down, oldest first.
    keys: std::collections::BTreeSet<u32>,
    /// The pointer buttons currently held down, smallest first.
    buttons: std::collections::BTreeSet<u8>,
}

impl HeldInput {
    /// Records one injected event: a press is now held, a release lets it go.
    ///
    /// Pointer motion and wheel turns hold nothing.
    pub fn record(&mut self, event: ControlEvent) {
        match event {
            ControlEvent::Key {
                keysym,
                pressed: true,
            } => {
                self.keys.insert(keysym);
            }
            ControlEvent::Key {
                keysym,
                pressed: false,
            } => {
                self.keys.remove(&keysym);
            }
            ControlEvent::Button {
                button,
                pressed: true,
            } => {
                self.buttons.insert(button);
            }
            ControlEvent::Button {
                button,
                pressed: false,
            } => {
                self.buttons.remove(&button);
            }
            ControlEvent::Pointer { .. } | ControlEvent::Wheel { .. } => {}
        }
    }

    /// Returns the releases that put every held key and button back up, and
    /// forgets them.
    ///
    /// Keys go up before buttons, in keysym and then button order, so one
    /// screen's releases are the same every time. Each key and button is
    /// released once.
    #[must_use]
    pub fn releases(&mut self) -> Vec<ControlEvent> {
        let keys = std::mem::take(&mut self.keys);
        let buttons = std::mem::take(&mut self.buttons);
        keys.into_iter()
            .map(|keysym| ControlEvent::Key {
                keysym,
                pressed: false,
            })
            .chain(buttons.into_iter().map(|button| ControlEvent::Button {
                button,
                pressed: false,
            }))
            .collect()
    }

    /// Whether the screen holds no key and no pointer button down.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }
}

/// Returns the wheel button and step count for one scroll delta.
///
/// X buttons 4 and 5 are one wheel step each: 4 turns up (a negative delta)
/// and 5 down. The count is capped so one action cannot spin the wheel forever.
/// The delta is never negated before the cap: `i32::MIN` has no positive
/// counterpart, so its distance comes from `unsigned_abs`.
#[cfg(target_os = "linux")]
fn scroll_steps(delta: i32) -> (u8, u32) {
    let button = if delta < 0 { 4 } else { 5 };
    (button, delta.unsigned_abs().min(10))
}

/// Returns the X keysym one character types as.
///
/// Latin-1 keysyms are their code point; every other character names itself
/// with the Unicode keysym range, which is how an application is told which
/// character a borrowed keycode produces.
#[must_use]
pub fn keysym_of(character: char) -> u32 {
    let code = character as u32;
    if code <= 0xff {
        code
    } else {
        0x0100_0000 | code
    }
}

/// Returns the keysym one key name in a chord names.
///
/// A name this screen knows is spelled out; any other single character is
/// itself.
#[must_use]
pub fn keysym(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(0xffe3),
        "shift" => Some(0xffe1),
        "alt" => Some(0xffe9),
        "super" | "meta" => Some(0xffeb),
        "enter" | "return" => Some(0xff0d),
        "tab" => Some(0xff09),
        "escape" | "esc" => Some(0xff1b),
        "backspace" => Some(0xff08),
        "delete" | "del" => Some(0xffff),
        "space" => Some(0x20),
        "home" => Some(0xff50),
        "end" => Some(0xff57),
        "pageup" | "page_up" => Some(0xff55),
        "pagedown" | "page_down" => Some(0xff56),
        "arrowup" | "arrow_up" => Some(0xff52),
        "arrowdown" | "arrow_down" => Some(0xff54),
        "arrowleft" | "arrow_left" => Some(0xff51),
        "arrowright" | "arrow_right" => Some(0xff53),
        "up" => Some(0xff52),
        "down" => Some(0xff54),
        "left" => Some(0xff51),
        "right" => Some(0xff53),
        "f1" => Some(0xffbe),
        "f2" => Some(0xffbf),
        "f3" => Some(0xffc0),
        "f4" => Some(0xffc1),
        "f5" => Some(0xffc2),
        "f6" => Some(0xffc3),
        "f7" => Some(0xffc4),
        "f8" => Some(0xffc5),
        "f9" => Some(0xffc6),
        "f10" => Some(0xffc7),
        "f11" => Some(0xffc8),
        "f12" => Some(0xffc9),
        "plus" => Some(0x2b),
        "minus" => Some(0x2d),
        "equal" => Some(0x3d),
        "insert" => Some(0xff63),
        "capslock" | "caps_lock" => Some(0xffe5),
        "print" => Some(0xff61),
        "pause" => Some(0xff13),
        _ => {
            let mut characters = name.chars();
            let only = characters.next()?;
            if characters.next().is_some() {
                return None;
            }
            Some(keysym_of(only))
        }
    }
}

/// The names a refused chord points the Model at.
#[cfg(target_os = "linux")]
const KEY_NAMES: &str = "use single characters or names like enter, tab, esc, backspace, \
    delete, arrows, home/end/pageup/pagedown, f1-f12, plus/minus/equal, insert, \
    capslock, print, pause, ctrl, shift, alt";

/// Splits a key chord while keeping a literal plus key unambiguous.
#[cfg(target_os = "linux")]
fn key_chord_names(chord: &str) -> Result<Vec<&str>, DriverError> {
    let chord = chord.trim();
    let names: Vec<&str> = if chord == "+" {
        vec!["+"]
    } else if let Some(modifiers) = chord.strip_suffix("++") {
        modifiers.split('+').map(str::trim).chain(["+"]).collect()
    } else {
        chord.split('+').map(str::trim).collect()
    };
    if names.iter().any(|name| name.is_empty()) {
        return Err(DriverError::Refused(format!(
            "a key chord has an empty name ({KEY_NAMES})"
        )));
    }
    Ok(names)
}

/// Resolves every name before a chord touches the keyboard.
#[cfg(target_os = "linux")]
fn key_chord_keysyms(chord: &str) -> Result<Vec<u32>, DriverError> {
    key_chord_names(chord)?
        .into_iter()
        .map(|name| {
            keysym(name).ok_or_else(|| {
                DriverError::Refused(format!(
                    "{name:?} is not a key this screen knows ({KEY_NAMES})"
                ))
            })
        })
        .collect()
}

/// One keycode a keysym resolves to, and the temporary remap it needs.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResolvedKey {
    /// The keycode that produces the keysym.
    keycode: u8,
    /// The keysym this keycode is remapped to for the event, when the
    /// display's first-level map cannot produce the keysym itself.
    borrowed: Option<u32>,
}

/// Resolves keysyms to keycodes, borrowing spare keycodes for what the
/// display's first-level map cannot produce.
///
/// Every keysym is resolved before any remap is made, so a set the spares
/// cannot cover is refused with nothing remapped. One spare serves every
/// occurrence of the same unmapped keysym, so one string or one held key
/// names a keycode once.
#[cfg(target_os = "linux")]
fn resolve_keys(
    by_keysym: &std::collections::HashMap<u32, u8>,
    spares: &[u8],
    keysyms: &[u32],
) -> Result<Vec<ResolvedKey>, DriverError> {
    let mut resolved = Vec::with_capacity(keysyms.len());
    let mut borrowed_by_keysym: std::collections::HashMap<u32, u8> =
        std::collections::HashMap::new();
    let mut spares = spares.iter().copied();
    for keysym in keysyms {
        if let Some(keycode) = by_keysym.get(keysym) {
            resolved.push(ResolvedKey {
                keycode: *keycode,
                borrowed: None,
            });
            continue;
        }
        if let Some(keycode) = borrowed_by_keysym.get(keysym) {
            resolved.push(ResolvedKey {
                keycode: *keycode,
                borrowed: Some(*keysym),
            });
            continue;
        }
        let Some(spare) = spares.next() else {
            return Err(DriverError::Refused(
                "no keycode can produce this input".to_owned(),
            ));
        };
        borrowed_by_keysym.insert(*keysym, spare);
        resolved.push(ResolvedKey {
            keycode: spare,
            borrowed: Some(*keysym),
        });
    }

    Ok(resolved)
}

/// The X server one desktop's drawable lives on, and what it takes to touch it.
#[cfg(target_os = "linux")]
pub struct ScreenDriver {
    connection: x11rb::rust_connection::RustConnection,
    root: x11rb::protocol::xproto::Window,
    width: u16,
    height: u16,
    /// How many keysyms each keycode carries.
    keysyms_per_keycode: usize,
    /// keysym -> keycode, first level only.
    by_keysym: std::collections::HashMap<u32, u8>,
    /// Every keysym the display's keyboard map can produce.
    known_keysyms: std::collections::HashSet<u32>,
    /// Keycodes no keysym uses, which text may borrow for one string.
    spare_keycodes: Vec<u8>,
}

/// Releases the server grab even when route verification or injection fails.
#[cfg(target_os = "linux")]
struct ServerGrab<'a>(&'a x11rb::rust_connection::RustConnection);

#[cfg(target_os = "linux")]
impl Drop for ServerGrab<'_> {
    fn drop(&mut self) {
        use x11rb::protocol::xproto::ConnectionExt as _;

        if let Ok(cookie) = self.0.ungrab_server() {
            let _ = cookie.check();
        }
    }
}

#[cfg(target_os = "linux")]
impl ScreenDriver {
    /// Opens a desktop's display.
    ///
    /// `display` is what `DISPLAY` holds, such as `:10`.
    pub fn open(display: &str) -> Result<Self, DriverError> {
        let (connection, screen) = x11rb::connect(Some(display))
            .map_err(|error| DriverError::Unavailable(format!("{display}: {error}")))?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .map(|root| root.root)
            .ok_or_else(|| DriverError::Unavailable(format!("{display} has no screen")))?;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let geometry = connection
            .get_geometry(root)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .reply()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        let (min_keycode, max_keycode) = (
            connection.setup().min_keycode,
            connection.setup().max_keycode,
        );
        let count = u16::from(max_keycode - min_keycode) + 1;
        let mapping = connection
            .get_keyboard_mapping(min_keycode, count as u8)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .reply()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        let keysyms_per_keycode = usize::from(mapping.keysyms_per_keycode);
        if keysyms_per_keycode == 0 {
            return Err(DriverError::Unavailable(
                "the display reports no keysyms per keycode".to_owned(),
            ));
        }
        let mut by_keysym = std::collections::HashMap::new();
        let mut known_keysyms = std::collections::HashSet::new();
        let mut spare_keycodes = Vec::new();
        for index in 0..usize::from(count) {
            let base = index * keysyms_per_keycode;
            let symbols = &mapping.keysyms[base..base + keysyms_per_keycode];
            known_keysyms.extend(symbols.iter().copied().filter(|symbol| *symbol != 0));
            if symbols.iter().all(|symbol| *symbol == 0) {
                spare_keycodes.push(min_keycode + index as u8);
            }
            if let Some(symbol) = symbols.first().filter(|symbol| **symbol != 0) {
                by_keysym
                    .entry(*symbol)
                    .or_insert(min_keycode + index as u8);
            }
        }
        Ok(Self {
            connection,
            root,
            width: geometry.width,
            height: geometry.height,
            keysyms_per_keycode,
            by_keysym,
            known_keysyms,
            spare_keycodes,
        })
    }

    /// Returns the display's size.
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Reads the desktop's pixels as the JPEG a Model reads.
    pub fn picture(&self) -> Result<Picture, DriverError> {
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

        let reply = self
            .connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                0,
                0,
                self.width,
                self.height,
                !0,
            )
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .reply()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        let format = self
            .connection
            .setup()
            .pixmap_formats
            .iter()
            .find(|format| format.depth == reply.depth)
            .copied()
            .ok_or_else(|| DriverError::Refused(format!("depth {} has no format", reply.depth)))?;
        let rgb = to_rgb(
            &reply.data,
            u32::from(self.width),
            u32::from(self.height),
            format.bits_per_pixel,
            format.scanline_pad,
            self.connection.setup().image_byte_order,
        )?;
        Ok(crate::picture::encode_picture(
            &rgb,
            u32::from(self.width),
            u32::from(self.height),
        )?)
    }

    /// Runs one pointer action, mapping its picture coordinates to the display.
    pub fn pointer(&self, action: Pointer) -> Result<(), DriverError> {
        match action {
            Pointer::Move { x, y } => self.move_to(x, y),
            Pointer::Click {
                x,
                y,
                button,
                count,
            } => {
                self.move_to(x, y)?;
                for _ in 0..count.max(1) {
                    self.button(button, true)?;
                    self.button(button, false)?;
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Ok(())
            }
            Pointer::Press { x, y, button } => {
                self.move_to(x, y)?;
                self.button(button, true)
            }
            Pointer::Release { button } => self.button(button, false),
            Pointer::Drag { from, to } => {
                self.move_to(from.0, from.1)?;
                self.button(1, true)?;
                self.move_to(to.0, to.1)?;
                self.button(1, false)
            }
            Pointer::Scroll { x, y, delta } => {
                self.move_to(x, y)?;
                let (button, steps) = scroll_steps(delta);
                for _ in 0..steps {
                    self.button(button, true)?;
                    self.button(button, false)?;
                }
                Ok(())
            }
        }
    }

    /// Returns where the pointer is, in display coordinates.
    pub fn pointer_position(&self) -> Result<(u16, u16), DriverError> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let reply = self
            .connection
            .query_pointer(self.root)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .reply()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        Ok((reply.root_x.unsigned_abs(), reply.root_y.unsigned_abs()))
    }

    /// Injects one event a viewer sent while holding control.
    ///
    /// The Space has already decided that this viewer holds the keyboard and
    /// mouse; this only carries the event to the desktop. Pointer coordinates
    /// are the display's own and land where the viewer pointed, a wheel delta
    /// becomes wheel-button turns, and a key names its keysym (see
    /// [`key_sym`](Self::key_sym)).
    pub fn inject(&self, event: ControlEvent) -> Result<(), DriverError> {
        match event {
            ControlEvent::Pointer { x, y } => self.fake_motion(x, y),
            ControlEvent::Button { button, pressed } => self.button(button, pressed),
            ControlEvent::Wheel { delta } => {
                let (button, steps) = scroll_steps(delta);
                for _ in 0..steps {
                    self.button(button, true)?;
                    self.button(button, false)?;
                }
                Ok(())
            }
            ControlEvent::Key { keysym, pressed } => self.key_sym(keysym, pressed),
        }
    }

    /// Whether the display's current keyboard map knows this keysym.
    ///
    /// Local control refuses unknown keysyms instead of allowing the text
    /// fallback to borrow a spare keycode and rewrite the shared keyboard map.
    #[cfg(target_os = "linux")]
    pub(crate) fn supports_key_sym(&self, keysym: u32) -> bool {
        self.known_keysyms.contains(&keysym)
    }

    /// Rechecks an input route and injects on the same X connection while no
    /// other client can change focus, window hierarchy, or grabs.
    pub(crate) fn inject_with_route(
        &self,
        event: ControlEvent,
        verify: impl FnOnce(&x11rb::rust_connection::RustConnection) -> Result<(), DriverError>,
    ) -> Result<(), DriverError> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        self.connection
            .grab_server()
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .check()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        let _server_grab = ServerGrab(&self.connection);
        verify(&self.connection)?;
        self.inject(event)
    }

    /// Injects one key event named by its keysym.
    ///
    /// A key event carries a keycode, not a keysym. The display's own keyboard
    /// map is the authority: the first-level keycode whose keysym matches is
    /// used as it is. A keysym the first level cannot produce borrows a spare
    /// keycode for this event alone, remapped and restored by the same rules
    /// [`type_text`](Self::type_text) uses for a whole string.
    pub fn key_sym(&self, keysym: u32, pressed: bool) -> Result<(), DriverError> {
        let keyboard = self.keyboard_for(&[keysym])?;
        let Some(keycode) = keyboard.keycodes.first().copied() else {
            return Err(DriverError::Refused(
                "no keycode can produce this input".to_owned(),
            ));
        };
        if let Err(error) = self.key(keycode, pressed) {
            // A key whose press failed must not stay down; a release that
            // failed left nothing to clear.
            if pressed {
                let _ = self.key(keycode, false);
            }
            let _ = self.release_remap(&keyboard.borrowed);
            return Err(error);
        }
        // A client translates a key event against its own copy of the
        // keyboard map and learns about a change through MappingNotify
        // asynchronously, so the borrowed keysym stays until the event just
        // sent has been translated. This is the same settle typing a whole
        // string uses, for the first and last event of a string alike.
        if !keyboard.borrowed.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        self.release_remap(&keyboard.borrowed)
    }

    /// Types text by borrowing spare keycodes for one whole string.
    ///
    /// XTest carries keycodes, not characters. A character the keyboard map
    /// cannot produce is remapped once for the whole string, before the first
    /// synthetic key, so the application sees one map update instead of one
    /// per character (measured: remapping per character garbles the text).
    ///
    /// The whole string is resolved before any key event, so a string the
    /// spares cannot cover is refused with nothing typed. Returns how many
    /// characters were typed, which is all of them: a partial string is an
    /// error, never a smaller success.
    pub fn type_text(&self, text: &str) -> Result<usize, DriverError> {
        let keyboard = self.keyboard(text)?;
        for keycode in &keyboard.keycodes {
            if let Err(error) = self
                .key(*keycode, true)
                .and_then(|()| self.key(*keycode, false))
            {
                // A key whose release failed must not stay down.
                let _ = self.key(*keycode, false);
                let _ = self.release_remap(&keyboard.borrowed);
                return Err(error);
            }
        }
        // A client translates a key event against its own copy of the
        // keyboard map, and learns about a change through MappingNotify
        // asynchronously. Keep the borrowed keysyms until the events just sent
        // have been translated; restoring at once can clear a keysym before a
        // slow client reads it, and that character is lost.
        if !keyboard.borrowed.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        self.release_remap(&keyboard.borrowed)?;

        Ok(keyboard.keycodes.len())
    }

    /// Presses a key chord: names joined by `+`, such as `ctrl+l`.
    ///
    /// Every name before the last one is held down while the last is tapped,
    /// so the desktop sees the chord a keyboard would send. The whole chord is
    /// resolved before any key goes down; if a key event fails once modifiers
    /// are down, every key already pressed is released before the error
    /// returns, and the borrowed keycodes are always restored.
    pub fn key_chord(&self, chord: &str) -> Result<(), DriverError> {
        let keysyms = key_chord_keysyms(chord)?;
        let keyboard = self.keyboard_for(&keysyms)?;
        let codes = &keyboard.keycodes;
        let held = codes.len().saturating_sub(1);
        // Track every key still down, so a failure mid-chord releases what it
        // already pressed instead of leaving a modifier stuck.
        let mut pressed: Vec<u8> = Vec::with_capacity(codes.len());
        let mut failure = None;
        for keycode in &codes[..held] {
            match self.key(*keycode, true) {
                Ok(()) => pressed.push(*keycode),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if failure.is_none()
            && let Some(tapped) = codes.get(held)
        {
            match self.key(*tapped, true) {
                Ok(()) => {
                    pressed.push(*tapped);
                    match self.key(*tapped, false) {
                        Ok(()) => {
                            pressed.pop();
                        }
                        Err(error) => failure = Some(error),
                    }
                }
                Err(error) => failure = Some(error),
            }
        }
        let mut first_error = failure;
        for keycode in pressed.iter().rev() {
            if let Err(error) = self.key(*keycode, false)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        let restored = self.release_remap(&keyboard.borrowed);
        match first_error {
            Some(error) => Err(error),
            None => restored,
        }
    }

    /// Presses or releases the left pointer button.
    pub fn left_button(&self, down: bool) -> Result<(), DriverError> {
        self.button(1, down)
    }

    /// Resolves a string's characters to keycodes, borrowing spare keycodes
    /// for the ones the current map cannot produce.
    fn keyboard(&self, text: &str) -> Result<Keyboard, DriverError> {
        let keysyms: Vec<u32> = text.chars().map(keysym_of).collect();
        self.keyboard_for(&keysyms)
    }

    /// Resolves keysyms to keycodes in one pass, borrowing spares as needed.
    ///
    /// Every keysym is resolved before the map changes, so a string the spares
    /// cannot cover is refused with nothing remapped and nothing typed. One
    /// spare serves every occurrence of the same unmapped keysym in the string.
    fn keyboard_for(&self, keysyms: &[u32]) -> Result<Keyboard, DriverError> {
        let resolved = resolve_keys(&self.by_keysym, &self.spare_keycodes, keysyms)?;
        let borrowed: Vec<(u8, u32)> = resolved
            .iter()
            .filter_map(|key| key.borrowed.map(|keysym| (key.keycode, keysym)))
            .collect();
        self.borrow_keycodes(&borrowed)?;

        Ok(Keyboard {
            keycodes: resolved.iter().map(|key| key.keycode).collect(),
            borrowed: borrowed.iter().map(|(keycode, _)| *keycode).collect(),
        })
    }

    /// Remaps the keycodes one call borrowed, one keycode per request.
    ///
    /// Only a borrowed keycode is written: a mapped keycode between two
    /// borrowed ones keeps its keysym, so typing never damages the keyboard
    /// map. A failed update restores the keycodes changed before it, so a
    /// broken call leaves no remap behind.
    fn borrow_keycodes(&self, borrowed: &[(u8, u32)]) -> Result<(), DriverError> {
        let mut changed: Vec<u8> = Vec::with_capacity(borrowed.len());
        for (keycode, keysym) in borrowed {
            let symbols = vec![*keysym; self.keysyms_per_keycode];
            match self.change_keyboard_mapping(*keycode, 1, &symbols) {
                Ok(()) => changed.push(*keycode),
                Err(error) => {
                    let _ = self.release_remap(&changed);
                    return Err(error);
                }
            }
        }
        if !borrowed.is_empty() {
            // The application must see the new map before the key events: the
            // server sends MappingNotify asynchronously. This settle is what
            // the spike measured (about 30 ms for a whole string).
            std::thread::sleep(std::time::Duration::from_millis(30));
        }

        Ok(())
    }

    /// Restores the borrowed keycodes to NoSymbol, so the map is as found.
    ///
    /// Every borrowed keycode is cleared even when one request fails, so a
    /// broken restore cannot leave another borrowed keycode remapped; the
    /// first error is returned.
    fn release_remap(&self, borrowed: &[u8]) -> Result<(), DriverError> {
        if borrowed.is_empty() {
            return Ok(());
        }
        let cleared = vec![0u32; self.keysyms_per_keycode];
        let mut first_error = None;
        for keycode in borrowed {
            if let Err(error) = self.change_keyboard_mapping(*keycode, 1, &cleared)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Replaces one range of the keyboard map.
    fn change_keyboard_mapping(
        &self,
        first: u8,
        count: u8,
        symbols: &[u32],
    ) -> Result<(), DriverError> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        self.connection
            .change_keyboard_mapping(count, first, self.keysyms_per_keycode as u8, symbols)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .check()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        self.connection
            .flush()
            .map_err(|error| DriverError::Refused(error.to_string()))
    }

    /// Sends one key event with XTest.
    fn key(&self, keycode: u8, press: bool) -> Result<(), DriverError> {
        use x11rb::protocol::xtest::ConnectionExt as _;

        let kind = if press {
            x11rb::protocol::xproto::KEY_PRESS_EVENT
        } else {
            x11rb::protocol::xproto::KEY_RELEASE_EVENT
        };
        self.connection
            .xtest_fake_input(kind, keycode, 0, self.root, 0, 0, 0)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .check()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        self.connection
            .flush()
            .map_err(|error| DriverError::Refused(error.to_string()))
    }

    /// Maps a picture coordinate to the display and moves the pointer there.
    fn move_to(&self, x: u32, y: u32) -> Result<(), DriverError> {
        let (display_x, display_y) = self.to_screen(x, y);
        self.fake_motion(display_x, display_y)
    }

    /// Maps a picture coordinate to the display's.
    ///
    /// The picture a Bot reads may be smaller than the display, so every
    /// coordinate it answers is scaled back here with the same rule
    /// [`Picture::to_screen`] uses, from the size the display's picture has
    /// once its longest edge is capped.
    fn to_screen(&self, x: u32, y: u32) -> (u16, u16) {
        crate::picture::map_to_display(
            (x, y),
            crate::picture::fit(u32::from(self.width), u32::from(self.height)),
            (u32::from(self.width), u32::from(self.height)),
        )
    }

    /// Moves the pointer with XTest, so the desktop's clients see a real one.
    fn fake_motion(&self, x: u16, y: u16) -> Result<(), DriverError> {
        use x11rb::protocol::xtest::ConnectionExt as _;

        self.connection
            .xtest_fake_input(
                x11rb::protocol::xproto::MOTION_NOTIFY_EVENT,
                0,
                0,
                self.root,
                i16::try_from(x).unwrap_or(i16::MAX),
                i16::try_from(y).unwrap_or(i16::MAX),
                0,
            )
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .check()
            .map_err(|error| DriverError::Refused(error.to_string()))
    }

    /// Presses or releases one pointer button with XTest.
    fn button(&self, button: u8, press: bool) -> Result<(), DriverError> {
        use x11rb::protocol::xtest::ConnectionExt as _;

        let kind = if press {
            x11rb::protocol::xproto::BUTTON_PRESS_EVENT
        } else {
            x11rb::protocol::xproto::BUTTON_RELEASE_EVENT
        };
        self.connection
            .xtest_fake_input(kind, button, 0, self.root, 0, 0, 0)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .check()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        self.connection
            .flush()
            .map_err(|error| DriverError::Refused(error.to_string()))
    }
}

/// Waits until a mapped client window is on the display.
///
/// A desktop starts its X server, window manager, and browser concurrently.
/// The browser process may still be alive while its first window has not been
/// mapped yet; reading the root then produces an all-black picture. Readiness
/// is a viewable window with a class, not merely a running browser process.
#[cfg(target_os = "linux")]
pub async fn wait_for_window(display: &str, limit: Duration) -> Result<(), DriverError> {
    let (connection, screen) = x11rb::connect(Some(display))
        .map_err(|error| DriverError::Unavailable(format!("{display}: {error}")))?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .map(|root| root.root)
        .ok_or_else(|| DriverError::Unavailable(format!("{display} has no screen")))?;
    let deadline = Instant::now() + limit;
    loop {
        if has_mapped_window(&connection, root)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(DriverError::WindowNotReady(format!(
                "no browser window appeared within {}s",
                limit.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A machine without an X server has no browser window to wait for.
#[cfg(not(target_os = "linux"))]
pub async fn wait_for_window(_display: &str, _limit: Duration) -> Result<(), DriverError> {
    Err(DriverError::Unavailable(
        "this platform has no X server".to_owned(),
    ))
}

/// How soon the wait for a window manager first looks.
#[cfg(target_os = "linux")]
const WINDOW_MANAGER_POLL_START: Duration = Duration::from_millis(10);
/// The longest interval the wait for a window manager sleeps.
#[cfg(target_os = "linux")]
const WINDOW_MANAGER_POLL_CAP: Duration = Duration::from_millis(50);

/// Waits until a window manager owns the display.
///
/// A browser that maps before the window manager has initialized can be left
/// unmapped forever. Waiting for the manager's root property avoids that race.
/// The wait starts at ten milliseconds and backs off to fifty: openbox answers
/// in about ten milliseconds, so a fixed slow poll only delays the screen.
#[cfg(target_os = "linux")]
pub async fn wait_for_window_manager(display: &str, limit: Duration) -> Result<(), DriverError> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let (connection, screen) = x11rb::connect(Some(display))
        .map_err(|error| DriverError::Unavailable(format!("{display}: {error}")))?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .map(|root| root.root)
        .ok_or_else(|| DriverError::Unavailable(format!("{display} has no screen")))?;
    let atom = connection
        .intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")
        .map_err(|error| DriverError::Unavailable(format!("{display}: {error}")))?
        .reply()
        .map_err(|error| DriverError::Unavailable(format!("{display}: {error}")))?
        .atom;
    let deadline = Instant::now() + limit;
    let mut wait = WINDOW_MANAGER_POLL_START;
    loop {
        let owned = connection
            .get_property(false, root, atom, AtomEnum::WINDOW, 0, 1)
            .ok()
            .and_then(|reply| reply.reply().ok())
            .is_some_and(|reply| !reply.value.is_empty());
        if owned {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(DriverError::WindowNotReady(format!(
                "no window manager appeared within {}s",
                limit.as_secs()
            )));
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(WINDOW_MANAGER_POLL_CAP);
    }
}

/// A machine without an X server has no window manager to wait for.
#[cfg(not(target_os = "linux"))]
pub async fn wait_for_window_manager(_display: &str, _limit: Duration) -> Result<(), DriverError> {
    Err(DriverError::Unavailable(
        "this platform has no X server".to_owned(),
    ))
}

/// Captures the first frame that has both a mapped window and painted
/// pixels.
///
/// The window manager can map a browser before the browser has painted its
/// first frame. Reading the root at that instant yields a blank rectangle, so
/// the capture is retried within the same readiness budget.
#[cfg(target_os = "linux")]
pub async fn picture_when_ready(display: &str, limit: Duration) -> Result<Picture, DriverError> {
    let deadline = Instant::now() + limit;
    wait_for_window(display, limit).await?;
    loop {
        let driver = ScreenDriver::open(display)?;
        let picture = driver.picture()?;
        if !picture.is_blank() {
            return Ok(picture);
        }
        if Instant::now() >= deadline {
            return Err(DriverError::WindowNotReady(format!(
                "the screen stayed blank for {}s",
                limit.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A machine without an X server has no frame to capture.
#[cfg(not(target_os = "linux"))]
pub async fn picture_when_ready(_display: &str, _limit: Duration) -> Result<Picture, DriverError> {
    Err(DriverError::Unavailable(
        "this platform has no X server".to_owned(),
    ))
}

/// Whether the tree under `window` holds a viewable client window.
#[cfg(target_os = "linux")]
fn has_mapped_window(
    connection: &x11rb::rust_connection::RustConnection,
    window: x11rb::protocol::xproto::Window,
) -> Result<bool, DriverError> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, MapState};

    let Some(attributes) = connection
        .get_window_attributes(window)
        .ok()
        .and_then(|reply| reply.reply().ok())
    else {
        return Ok(false);
    };
    let Some(geometry) = connection
        .get_geometry(window)
        .ok()
        .and_then(|reply| reply.reply().ok())
    else {
        return Ok(false);
    };
    let Some(class) = connection
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
        .ok()
        .and_then(|reply| reply.reply().ok())
    else {
        return Ok(false);
    };
    if attributes.map_state == MapState::VIEWABLE
        && geometry.width >= 64
        && geometry.height >= 64
        && !class.value.is_empty()
    {
        return Ok(true);
    }
    let Some(tree) = connection
        .query_tree(window)
        .ok()
        .and_then(|reply| reply.reply().ok())
    else {
        return Ok(false);
    };
    for child in tree.children {
        if has_mapped_window(connection, child)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One X11 connection that answers whether a display shows a mapped window.
///
/// The desktop's settle loop asks repeatedly: a browser whose window is
/// already mapped is served at once instead of after a fixed sleep. Opening
/// one connection and reusing it keeps a 600ms wait from opening up to thirty.
#[cfg(target_os = "linux")]
pub(crate) struct MappedWindowProbe {
    connection: x11rb::rust_connection::RustConnection,
    root: x11rb::protocol::xproto::Window,
}

#[cfg(target_os = "linux")]
impl MappedWindowProbe {
    /// Opens the display once; every [`Self::check`] reuses this connection.
    pub(crate) fn open(display: &str) -> Result<Self, DriverError> {
        let (connection, screen) = x11rb::connect(Some(display))
            .map_err(|error| DriverError::Unavailable(format!("{display}: {error}")))?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .map(|root| root.root)
            .ok_or_else(|| DriverError::Unavailable(format!("{display} has no screen")))?;
        Ok(Self { connection, root })
    }

    /// Whether the display currently shows a viewable client window.
    pub(crate) fn check(&self) -> Result<bool, DriverError> {
        has_mapped_window(&self.connection, self.root)
    }
}

/// A machine without an X server has no window to find.
#[cfg(not(target_os = "linux"))]
pub(crate) struct MappedWindowProbe;

#[cfg(not(target_os = "linux"))]
impl MappedWindowProbe {
    /// A machine without an X server cannot open a display.
    pub(crate) fn open(_display: &str) -> Result<Self, DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server has no window to find.
    pub(crate) fn check(&self) -> Result<bool, DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }
}

/// Converts one X image to tightly packed RGB.
///
/// The X server may pad each row and may store the channels in either order;
/// both are read from the connection's own setup, so a desktop's pixels are
/// interpreted the way that server says they are.
#[cfg(target_os = "linux")]
pub(crate) fn to_rgb(
    data: &[u8],
    width: u32,
    height: u32,
    bits_per_pixel: u8,
    scanline_pad: u8,
    byte_order: x11rb::protocol::xproto::ImageOrder,
) -> Result<Vec<u8>, DriverError> {
    let bytes_per_pixel = usize::from(bits_per_pixel / 8);
    if bytes_per_pixel < 3 {
        return Err(DriverError::Unavailable(format!(
            "the screen has {bits_per_pixel} bits per pixel"
        )));
    }
    let row_bytes = width as usize * bytes_per_pixel;
    let padded = row_bytes.div_ceil(usize::from(scanline_pad / 8)) * usize::from(scanline_pad / 8);
    let expected = padded
        .checked_mul(height as usize)
        .ok_or_else(|| DriverError::Refused("the screen is too large".to_owned()))?;
    if data.len() < expected {
        return Err(DriverError::Refused(format!(
            "the screen sent {} bytes, not {expected}",
            data.len()
        )));
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for row in 0..height as usize {
        let start = row * padded;
        for column in 0..width as usize {
            let pixel = start + column * bytes_per_pixel;
            let red = data[pixel];
            let green = data[pixel + 1];
            let blue = data[pixel + 2];
            let (red, blue) = match byte_order {
                x11rb::protocol::xproto::ImageOrder::LSB_FIRST => (blue, red),
                _ => (red, blue),
            };
            rgb.extend_from_slice(&[red, green, blue]);
        }
    }
    Ok(rgb)
}

/// A machine without an X server has no screen to drive.
#[cfg(not(target_os = "linux"))]
pub struct ScreenDriver {
    _private: (),
}

#[cfg(not(target_os = "linux"))]
impl ScreenDriver {
    /// A machine without an X server cannot open a display.
    pub fn open(_display: &str) -> Result<Self, DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server has no size.
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        (0, 0)
    }

    /// A machine without an X server has no pixels.
    pub fn picture(&self) -> Result<Picture, DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server takes no pointer.
    pub fn pointer(&self, _action: Pointer) -> Result<(), DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server has no pointer.
    pub fn pointer_position(&self) -> Result<(u16, u16), DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server types no text.
    pub fn type_text(&self, _text: &str) -> Result<usize, DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server presses no key chord.
    pub fn key_chord(&self, _chord: &str) -> Result<(), DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server has no pointer buttons.
    pub fn left_button(&self, _down: bool) -> Result<(), DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server injects no viewer input.
    pub fn inject(&self, _event: ControlEvent) -> Result<(), DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }

    /// A machine without an X server injects no key.
    pub fn key_sym(&self, _keysym: u32, _pressed: bool) -> Result<(), DriverError> {
        Err(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{DriverError, HeldInput, Pointer, ScreenDriver, to_rgb};
    use crate::channel::ControlEvent;

    #[test]
    fn one_pixel_of_each_channel_survives_the_picture_size() {
        // Four pixels, padded to a 4-byte boundary: the last row carries the
        // padding the X server adds, and it must not shift the picture.
        let data = [
            0, 0, 255, 0, // red as the server stores it
            0, 255, 0, 0, // green
            255, 0, 0, 0, // blue
            255, 255, 255, 0, // white
        ];
        let rgb = to_rgb(
            &data,
            4,
            1,
            32,
            32,
            x11rb::protocol::xproto::ImageOrder::LSB_FIRST,
        )
        .expect("the row converts");
        assert_eq!(rgb, vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
    }

    #[test]
    fn a_row_shorter_than_its_pixels_is_refused() {
        let error = to_rgb(
            &[0, 0, 0, 0],
            4,
            1,
            32,
            32,
            x11rb::protocol::xproto::ImageOrder::LSB_FIRST,
        )
        .expect_err("a short row");
        assert!(matches!(error, DriverError::Refused(_)), "{error}");
    }

    #[test]
    fn a_display_without_an_x_server_is_unavailable() {
        // This checks the failure shape rather than a running desktop: a
        // display name nothing listens on cannot open.
        let Err(error) = ScreenDriver::open(":42") else {
            panic!("a display nothing listens on cannot open");
        };
        assert!(matches!(error, DriverError::Unavailable(_)), "{error}");
    }

    #[test]
    fn a_character_names_the_keysym_that_types_it() {
        assert_eq!(super::keysym_of('a'), 0x61);
        assert_eq!(super::keysym_of('!'), 0x21);
        assert_eq!(super::keysym_of('世'), 0x0100_4e16);
    }

    #[test]
    fn a_chord_names_keys_and_a_key_without_a_name() {
        assert_eq!(super::keysym("Enter"), Some(0xff0d));
        assert_eq!(super::keysym("ctrl"), Some(0xffe3));
        assert_eq!(super::keysym("ArrowDown"), Some(0xff54));
        assert_eq!(super::keysym("arrow_up"), Some(0xff52));
        assert_eq!(super::keysym("F5"), Some(0xffc2));
        assert_eq!(super::keysym("f12"), Some(0xffc9));
        assert_eq!(super::keysym("plus"), Some(0x2b));
        assert_eq!(super::keysym("+"), Some(0x2b));
        assert_eq!(super::keysym("minus"), Some(0x2d));
        assert_eq!(super::keysym("equal"), Some(0x3d));
        assert_eq!(super::keysym("insert"), Some(0xff63));
        assert_eq!(super::keysym("caps_lock"), Some(0xffe5));
        assert_eq!(super::keysym("print"), Some(0xff61));
        assert_eq!(super::keysym("pause"), Some(0xff13));
        assert_eq!(super::keysym("ab"), None, "two characters are not a key");
        assert_eq!(super::keysym("k"), Some(0x6b));
    }

    #[test]
    fn a_chord_keeps_a_literal_plus_and_rejects_empty_names() {
        for (chord, expected) in [
            ("+", vec!["+"]),
            ("ctrl++", vec!["ctrl", "+"]),
            ("ctrl+shift++", vec!["ctrl", "shift", "+"]),
            ("ArrowDown", vec!["ArrowDown"]),
            ("F5", vec!["F5"]),
            ("ctrl+plus", vec!["ctrl", "plus"]),
        ] {
            assert_eq!(super::key_chord_names(chord).unwrap(), expected, "{chord}");
        }
        for chord in ["+a", "ctrl+", "++", "ctrl++a"] {
            let error = super::key_chord_names(chord).unwrap_err();
            assert!(error.to_string().contains("f1-f12"), "{chord}: {error}");
            assert!(error.to_string().contains("plus"), "{chord}: {error}");
        }
        let error = super::key_chord_keysyms("not-a-key").unwrap_err();
        assert!(error.to_string().contains("f1-f12"), "{error}");
    }

    #[test]
    fn a_window_readiness_failure_does_not_claim_the_screen_is_missing() {
        let error = DriverError::WindowNotReady("no browser window appeared within 20s".into());
        assert_eq!(error.to_string(), "no browser window appeared within 20s");
        assert!(!error.to_string().contains("no screen"));
    }

    #[test]
    fn a_scroll_delta_names_a_wheel_button_and_a_capped_step_count() {
        assert_eq!(super::scroll_steps(0), (5, 0));
        assert_eq!(super::scroll_steps(1), (5, 1));
        assert_eq!(super::scroll_steps(-1), (4, 1));
        assert_eq!(super::scroll_steps(100), (5, 10), "a huge delta is capped");
        assert_eq!(super::scroll_steps(-100), (4, 10));
        // The smallest delta must not be negated: it has no positive
        // counterpart and would panic.
        assert_eq!(super::scroll_steps(i32::MIN), (4, 10));
    }

    #[test]
    fn pointer_actions_name_picture_coordinates() {
        let move_pointer = Pointer::Move { x: 10, y: 20 };
        assert_eq!(move_pointer, Pointer::Move { x: 10, y: 20 });
        let click = Pointer::Click {
            x: 1,
            y: 2,
            button: 1,
            count: 2,
        };
        assert_eq!(click, click.clone());
    }

    #[test]
    fn a_keycode_the_first_level_maps_is_used_as_it_is() {
        let by_keysym = std::collections::HashMap::from([(0x61, 38)]);
        let resolved = super::resolve_keys(&by_keysym, &[100], &[0x61]).expect("a mapped key");
        assert_eq!(
            resolved,
            vec![super::ResolvedKey {
                keycode: 38,
                borrowed: None,
            }]
        );
    }

    #[test]
    fn a_keysym_the_first_level_cannot_produce_borrows_a_spare() {
        let by_keysym = std::collections::HashMap::from([(0x61, 38)]);
        let resolved = super::resolve_keys(&by_keysym, &[100], &[0x48]).expect("a borrowed key");
        assert_eq!(
            resolved,
            vec![super::ResolvedKey {
                keycode: 100,
                borrowed: Some(0x48),
            }]
        );
    }

    #[test]
    fn one_spare_serves_every_occurrence_of_an_unmapped_keysym() {
        let resolved = super::resolve_keys(
            &std::collections::HashMap::new(),
            &[100, 101],
            &[0x48, 0x48, 0x49],
        )
        .expect("the spares cover the set");
        assert_eq!(
            resolved,
            vec![
                super::ResolvedKey {
                    keycode: 100,
                    borrowed: Some(0x48),
                },
                super::ResolvedKey {
                    keycode: 100,
                    borrowed: Some(0x48),
                },
                super::ResolvedKey {
                    keycode: 101,
                    borrowed: Some(0x49),
                },
            ],
            "a repeated keysym borrows nothing twice"
        );
    }

    #[test]
    fn a_screen_given_back_releases_every_key_and_button_still_down() {
        let mut held = HeldInput::default();
        // Shift and the left button are down; the letter under them went up
        // while the viewer still had control.
        held.record(ControlEvent::Key {
            keysym: 0xffe1,
            pressed: true,
        });
        held.record(ControlEvent::Key {
            keysym: 0x41,
            pressed: true,
        });
        held.record(ControlEvent::Key {
            keysym: 0x41,
            pressed: false,
        });
        held.record(ControlEvent::Button {
            button: 1,
            pressed: true,
        });
        // Pointer motion and wheel turns hold nothing.
        held.record(ControlEvent::Pointer { x: 4, y: 5 });
        held.record(ControlEvent::Wheel { delta: 2 });
        assert!(!held.is_empty());

        assert_eq!(
            held.releases(),
            [
                ControlEvent::Key {
                    keysym: 0xffe1,
                    pressed: false,
                },
                ControlEvent::Button {
                    button: 1,
                    pressed: false,
                },
            ],
            "the release names the keysym the press named, once"
        );
        assert!(held.is_empty(), "a released screen holds nothing");
        assert!(held.releases().is_empty(), "a released screen owes nothing");
    }

    #[test]
    fn keysyms_the_spares_cannot_cover_are_refused_before_any_remap() {
        let error = super::resolve_keys(&std::collections::HashMap::new(), &[100], &[0x48, 0x49])
            .expect_err("one spare cannot cover two keysyms");
        assert!(error.to_string().contains("no keycode"), "{error}");
    }
}
