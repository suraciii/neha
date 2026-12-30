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

use crate::screen_backend::{InjectCancel, InjectOutcome};
use neha_computer::channel::ControlEvent;
use neha_computer::picture::Picture;
#[cfg(target_os = "linux")]
use x11rb::connection::Connection as _;

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

pub use neha::computer::{Pointer, ScreenCommand, ScrollDirection};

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
    Picture(#[from] neha_computer::picture::PictureError),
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
            ControlEvent::Pointer { .. }
            | ControlEvent::Wheel { .. }
            | ControlEvent::Text { .. } => {}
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

/// Returns the horizontal wheel button and step count for one `dx`.
///
/// X buttons 6 and 7 turn the wheel left and right, one step each: 6 turns
/// left (a negative `dx`) and 7 right. The count is capped like
/// [`scroll_steps`], and the delta is never negated before the cap.
#[cfg(target_os = "linux")]
fn horizontal_scroll_steps(dx: i32) -> (u8, u32) {
    let button = if dx < 0 { 6 } else { 7 };
    (button, dx.unsigned_abs().min(10))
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

/// Returns the X keysym one character of submitted text types as.
///
/// Newline and tab name the Return and Tab keys, so a text submission submits a
/// form or moves focus the way the keyboard would. Every other character keeps
/// [`keysym_of`]'s mapping.
#[must_use]
#[cfg(target_os = "linux")]
pub(crate) fn text_keysym_of(character: char) -> u32 {
    match character {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        _ => keysym_of(character),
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

/// Splits a text's keysyms into contiguous batches the spare keycodes can cover.
///
/// Each batch names at most `spares` distinct keysyms the first-level map
/// cannot produce, so [`resolve_keys`] needs no more spares than the display
/// has. A repeated unmapped keysym shares one spare inside its batch. With no
/// spare, an unmapped keysym stays in a one-element batch that resolution
/// refuses before any remap, while an all-mapped text stays one batch.
#[cfg(target_os = "linux")]
fn text_batches<'a>(
    keysyms: &'a [u32],
    by_keysym: &std::collections::HashMap<u32, u8>,
    spares: usize,
) -> Vec<&'a [u32]> {
    let mut batches = Vec::new();
    let mut start = 0;
    while start < keysyms.len() {
        let mut borrowed = std::collections::HashSet::new();
        let mut end = start;
        while end < keysyms.len() {
            let keysym = keysyms[end];
            if !by_keysym.contains_key(&keysym) {
                if borrowed.len() >= spares && !borrowed.contains(&keysym) {
                    break;
                }
                borrowed.insert(keysym);
            }
            end += 1;
        }
        if end == start {
            // An unmapped keysym with no spare to borrow stays in its own
            // batch, which resolution refuses before typing anything.
            end += 1;
        }
        batches.push(&keysyms[start..end]);
        start = end;
    }
    batches
}

/// One keycode and whether producing its keysym needs Shift held.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyStroke {
    /// The keycode to press.
    keycode: u8,
    /// Whether the keysym lives on the map's second level and so needs
    /// `Shift_L` held while the keycode is pressed.
    shift: bool,
}

/// The parts of a display's keyboard map the driver uses.
#[cfg(target_os = "linux")]
#[derive(Debug, Default, PartialEq, Eq)]
struct KeyboardLayout {
    /// keysym -> keycode, first level only, for Hosted text remapping.
    by_keysym: std::collections::HashMap<u32, u8>,
    /// keysym -> keycode and Shift need, for the first two levels.
    key_strokes: std::collections::HashMap<u32, KeyStroke>,
    /// The Shift_L keycode, or Shift_R when the map has no Shift_L.
    shift_keycode: Option<u8>,
    /// Every Shift keycode the map names, to notice a viewer holding Shift.
    shift_keycodes: Vec<u8>,
    /// Keycodes no keysym uses, which Hosted text may borrow for one batch.
    spare_keycodes: Vec<u8>,
}

/// Reads the first two levels of one X keyboard map.
///
/// Level zero is used as it is. Level one is reached with `Shift_L`, except
/// where the same keysym already has a level-zero keycode: direct injection
/// wins so a keysym the first level produces never presses Shift. Keysyms
/// above the second level are not in `key_strokes`, so Local injection refuses
/// them instead of borrowing a spare keycode or guessing another modifier.
#[cfg(target_os = "linux")]
fn parse_keyboard_layout(
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: &[u32],
) -> KeyboardLayout {
    let mut layout = KeyboardLayout::default();
    let keycodes = keysyms.len() / keysyms_per_keycode;
    for index in 0..keycodes {
        let symbols = &keysyms[index * keysyms_per_keycode..(index + 1) * keysyms_per_keycode];
        let keycode = min_keycode + index as u8;
        if symbols.iter().all(|symbol| *symbol == 0) {
            layout.spare_keycodes.push(keycode);
        }
        if let Some(symbol) = symbols.first().copied().filter(|symbol| *symbol != 0) {
            layout.by_keysym.entry(symbol).or_insert(keycode);
            layout.key_strokes.entry(symbol).or_insert(KeyStroke {
                keycode,
                shift: false,
            });
            if symbol == 0xffe1 || symbol == 0xffe2 {
                if !layout.shift_keycodes.contains(&keycode) {
                    layout.shift_keycodes.push(keycode);
                }
                if symbol == 0xffe1 || layout.shift_keycode.is_none() {
                    layout.shift_keycode = Some(keycode);
                }
            }
        }
    }
    for index in 0..keycodes {
        let symbols = &keysyms[index * keysyms_per_keycode..(index + 1) * keysyms_per_keycode];
        let keycode = min_keycode + index as u8;
        if let Some(symbol) = symbols.get(1).copied().filter(|symbol| *symbol != 0) {
            layout.key_strokes.entry(symbol).or_insert(KeyStroke {
                keycode,
                shift: true,
            });
        }
    }
    layout
}

/// Whether `pid` belongs to `group`, refusing values the kernel would see as
/// negative or the "current process" sentinel.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn process_in_group(pid: u32, group: u32) -> bool {
    let (Ok(pid), Ok(group)) = (libc::pid_t::try_from(pid), libc::pid_t::try_from(group)) else {
        return false;
    };
    if pid <= 0 || group <= 0 {
        return false;
    }
    // SAFETY: pid is strictly positive, so getpgid queries that process only.
    unsafe { libc::getpgid(pid) == group }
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
    /// keysym -> keycode and Shift need, first two levels only.
    key_strokes: std::collections::HashMap<u32, KeyStroke>,
    /// Keycode of Shift_L (or Shift_R) for level-two Local injection.
    shift_keycode: Option<u8>,
    /// Every Shift keycode the map names.
    shift_keycodes: Vec<u8>,
    /// Keycodes no keysym uses, which text may borrow for one string.
    spare_keycodes: Vec<u8>,
}

/// The keyboard map fields refreshed together on a `MappingNotify`.
#[cfg(target_os = "linux")]
struct KeyboardFields {
    keysyms_per_keycode: usize,
    by_keysym: std::collections::HashMap<u32, u8>,
    key_strokes: std::collections::HashMap<u32, KeyStroke>,
    shift_keycode: Option<u8>,
    shift_keycodes: Vec<u8>,
    spare_keycodes: Vec<u8>,
}

/// Reads the current keyboard mapping from one open X connection.
#[cfg(target_os = "linux")]
fn read_keyboard(
    connection: &x11rb::rust_connection::RustConnection,
) -> Result<KeyboardFields, DriverError> {
    use x11rb::protocol::xproto::ConnectionExt as _;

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
    let layout = parse_keyboard_layout(min_keycode, keysyms_per_keycode, &mapping.keysyms);
    Ok(KeyboardFields {
        keysyms_per_keycode,
        by_keysym: layout.by_keysym,
        key_strokes: layout.key_strokes,
        shift_keycode: layout.shift_keycode,
        shift_keycodes: layout.shift_keycodes,
        spare_keycodes: layout.spare_keycodes,
    })
}

/// The X connections reused by every Local input and capture path.
///
/// Opening a connection and reading the shared keyboard map for every pointer
/// event is far more work than the event itself, while the map only changes
/// when the server sends `MappingNotify`. One connection per display is kept
/// here and refreshed before each use; a closed connection is dropped and
/// reopened on the next use.
#[cfg(target_os = "linux")]
static SHARED_DRIVERS: LazyLock<Mutex<HashMap<String, Arc<Mutex<ScreenDriver>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// How many displays keep a reused connection at once.
///
/// A Hosted Computer may start and stop screens over a long lifetime. Evicting
/// an arbitrary idle entry when the table is full keeps stopped displays from
/// retaining connections forever; the next use of an evicted display simply
/// opens it again.
#[cfg(target_os = "linux")]
const MAX_SHARED_DRIVERS: usize = 16;

/// Returns the cached connection for one display, opening it on first use.
#[cfg(target_os = "linux")]
fn shared_driver(display: &str) -> Result<Arc<Mutex<ScreenDriver>>, DriverError> {
    if let Some(driver) = SHARED_DRIVERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(display)
    {
        return Ok(Arc::clone(driver));
    }
    let driver = Arc::new(Mutex::new(ScreenDriver::open(display)?));
    let mut drivers = SHARED_DRIVERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Another thread may have opened the same display while this one was
    // connecting; share its connection instead of keeping a duplicate.
    if let Some(existing) = drivers.get(display) {
        return Ok(Arc::clone(existing));
    }
    if drivers.len() >= MAX_SHARED_DRIVERS
        && let Some(oldest) = drivers.keys().next().cloned()
    {
        drivers.remove(&oldest);
    }
    drivers.insert(display.to_owned(), Arc::clone(&driver));
    Ok(driver)
}

/// Forgets one cached connection after it fails or closes.
#[cfg(target_os = "linux")]
fn forget_shared_driver(display: &str, driver: &Arc<Mutex<ScreenDriver>>) {
    let mut drivers = SHARED_DRIVERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if drivers
        .get(display)
        .is_some_and(|cached| Arc::ptr_eq(cached, driver))
    {
        drivers.remove(display);
    }
}

/// Runs one display operation on the reused connection for `display`.
///
/// A connection that closed since its last use is forgotten and reopened once;
/// a refresh or open failure is mapped with `map_error`. The work itself runs
/// at most once, so a failed input injection is never retried after it may
/// have reached the display.
#[cfg(target_os = "linux")]
pub(crate) fn with_shared_driver<T, E>(
    display: &str,
    map_error: impl Fn(DriverError) -> E,
    work: impl FnOnce(&ScreenDriver) -> Result<T, E>,
) -> Result<T, E> {
    let mut work = Some(work);
    let mut attempts = 0u8;
    loop {
        let shared = match shared_driver(display) {
            Ok(shared) => shared,
            Err(error) => return Err(map_error(error)),
        };
        let mut driver = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = driver.prepare() {
            drop(driver);
            forget_shared_driver(display, &shared);
            attempts += 1;
            if attempts >= 2 {
                return Err(map_error(error));
            }
            continue;
        }
        return (work.take().expect("the shared driver work runs once"))(&driver);
    }
}

/// A machine without an X server opens no reused connection.
#[cfg(not(target_os = "linux"))]
pub(crate) fn with_shared_driver<T, E>(
    display: &str,
    map_error: impl Fn(DriverError) -> E,
    _work: impl FnOnce(&ScreenDriver) -> Result<T, E>,
) -> Result<T, E> {
    match ScreenDriver::open(display) {
        Ok(_) => Err(map_error(DriverError::Unavailable(
            "this platform has no X server".to_owned(),
        ))),
        Err(error) => Err(map_error(error)),
    }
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

/// One batch's restore wait, covering a slow client under load.
#[cfg(target_os = "linux")]
const REMAP_SETTLE: Duration = Duration::from_millis(500);

/// The settle used after a call's total settle budget is spent.
#[cfg(target_os = "linux")]
const REMAP_SETTLE_FALLBACK: Duration = Duration::from_millis(100);

/// The extra settle available to one fallback remap call.
///
/// Once it is spent, the remaining batches use the short fallback settle so a
/// long input still finishes; this is not a strict upper bound on the total
/// wait.
#[cfg(target_os = "linux")]
const REMAP_SETTLE_BUDGET: Duration = Duration::from_secs(8);

/// Takes the next batch's settle from a text's total budget.
#[cfg(target_os = "linux")]
fn take_remap_settle(budget: &mut Duration) -> Duration {
    let settle = if *budget >= REMAP_SETTLE {
        REMAP_SETTLE
    } else {
        REMAP_SETTLE_FALLBACK
    };
    *budget = budget.saturating_sub(settle);
    settle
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
        let keyboard = read_keyboard(&connection)?;
        Ok(Self {
            connection,
            root,
            width: geometry.width,
            height: geometry.height,
            keysyms_per_keycode: keyboard.keysyms_per_keycode,
            by_keysym: keyboard.by_keysym,
            key_strokes: keyboard.key_strokes,
            shift_keycode: keyboard.shift_keycode,
            shift_keycodes: keyboard.shift_keycodes,
            spare_keycodes: keyboard.spare_keycodes,
        })
    }

    /// Refreshes the geometry and, after a `MappingNotify`, the keyboard map
    /// of this reused connection.
    ///
    /// The X server sends `MappingNotify` to every client when the shared
    /// keyboard map changes, so draining pending events after the geometry
    /// round trip keeps a persistent connection's map as current as one
    /// opened per event, without leaving a change one operation behind.
    fn prepare(&mut self) -> Result<(), DriverError> {
        use x11rb::protocol::Event;
        use x11rb::protocol::xproto::ConnectionExt as _;

        let geometry = self
            .connection
            .get_geometry(self.root)
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .reply()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        self.width = geometry.width;
        self.height = geometry.height;
        // Drain only after the geometry round trip: anything the server sent
        // while answering is queued by then and is applied before the caller
        // uses this connection.
        let mut mapping_changed = false;
        loop {
            match self.connection.poll_for_event() {
                Ok(Some(Event::MappingNotify(_))) => mapping_changed = true,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    return Err(DriverError::Unavailable(format!(
                        "the display connection closed: {error}"
                    )));
                }
            }
        }
        if mapping_changed {
            let keyboard = read_keyboard(&self.connection)?;
            self.keysyms_per_keycode = keyboard.keysyms_per_keycode;
            self.by_keysym = keyboard.by_keysym;
            self.key_strokes = keyboard.key_strokes;
            self.shift_keycode = keyboard.shift_keycode;
            self.shift_keycodes = keyboard.shift_keycodes;
            self.spare_keycodes = keyboard.spare_keycodes;
        }
        Ok(())
    }

    /// Returns the display's size.
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Reads the desktop's pixels as the JPEG a Model reads.
    pub fn picture(&self) -> Result<Picture, DriverError> {
        let (rgb, width, height) = self.raw_rgb()?;
        Ok(neha_computer::picture::encode_picture_owned(
            rgb, width, height,
        )?)
    }

    /// Reads the desktop's pixels as a tightly packed RGB frame.
    ///
    /// A caller that waits for painted pixels can inspect the raw frame before
    /// deciding to encode it.
    pub(crate) fn raw_rgb(&self) -> Result<(Vec<u8>, u32, u32), DriverError> {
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
        Ok((rgb, u32::from(self.width), u32::from(self.height)))
    }

    /// The reused X connection this driver owns.
    pub(crate) fn connection(&self) -> &x11rb::rust_connection::RustConnection {
        &self.connection
    }

    /// The root window of this desktop.
    pub(crate) fn root(&self) -> x11rb::protocol::xproto::Window {
        self.root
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
            Pointer::Scroll { x, y, delta, dx } => {
                self.move_to(x, y)?;
                for (button, steps) in [scroll_steps(delta), horizontal_scroll_steps(dx)] {
                    for _ in 0..steps {
                        self.button(button, true)?;
                        self.button(button, false)?;
                    }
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

    /// The process id owning the display's current keyboard focus, when it
    /// can be attributed to a client window.
    pub(crate) fn focused_process(&self) -> Option<u32> {
        crate::screen_backend::linux::focused_process(&self.connection, self.root)
    }

    /// Whether the keyboard-focus client belongs to `group`.
    ///
    /// The browser is started in its own process group. A wrapper that spawns
    /// instead of exec'ing still leaves its browser in that group, while an
    /// unrelated X client such as an xterm keeps its own group.
    pub(crate) fn focused_process_in_group(&self, group: u32) -> bool {
        let Some(pid) = self.focused_process() else {
            return false;
        };
        process_in_group(pid, group)
    }

    /// Injects one event a viewer sent while holding control.
    ///
    /// The Space has already decided that this viewer holds the keyboard and
    /// mouse; this only carries the event to the desktop. Pointer coordinates
    /// are the display's own and land where the viewer pointed, a wheel delta
    /// becomes wheel-button turns, and a key names its keysym (see
    /// [`key_sym`](Self::key_sym)).
    pub fn inject(&self, event: ControlEvent) -> Result<(), DriverError> {
        self.inject_cancellable(&event, &InjectCancel::new())
            .map(|_| ())
    }

    /// Injects one viewer event, stopping a long text submission as soon as
    /// `cancel` is raised.
    ///
    /// A cancelled text is a partial success: the characters already typed
    /// stay typed, the rest are never sent, and the keyboard map is restored.
    pub(crate) fn inject_cancellable(
        &self,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
        // A release that landed before the backend started must not produce
        // any key, button, wheel, or modifier change.
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        match event {
            ControlEvent::Pointer { x, y } => {
                if cancel.is_cancelled() {
                    return Ok(InjectOutcome::Cancelled);
                }
                self.fake_motion(*x, *y).map(|()| InjectOutcome::Applied)
            }
            ControlEvent::Button { button, pressed } => {
                if cancel.is_cancelled() {
                    return Ok(InjectOutcome::Cancelled);
                }
                self.button(*button, *pressed)
                    .map(|()| InjectOutcome::Applied)
            }
            ControlEvent::Wheel { delta, dx } => self.wheel(*delta, *dx, cancel),
            ControlEvent::Key { keysym, pressed } => {
                self.key_sym_inner(*keysym, *pressed, Some(cancel))
            }
            ControlEvent::Text { text } => self.type_text_cancellable(text, cancel).map(|typed| {
                if typed == 0 && cancel.is_cancelled() {
                    InjectOutcome::Cancelled
                } else {
                    InjectOutcome::Applied
                }
            }),
        }
    }

    /// Exposes the cancellable injection path to the integration tests.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn inject_cancellable_for_test(
        &self,
        event: ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
        self.inject_cancellable(&event, cancel)
    }

    /// Runs the Local route verification and cancels the token during it, so
    /// a test can prove nothing reaches the display after verification.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn inject_cancelled_after_verification_for_test(
        &self,
        event: ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
        self.inject_with_route(&event, cancel, |_| {
            cancel.cancel();
            Ok(())
        })
    }

    /// Turns both wheel axes into X wheel-button steps.
    ///
    /// The vertical axis uses buttons 4 and 5 and the horizontal axis buttons
    /// 6 and 7; each axis is capped independently at ten steps.
    fn wheel(
        &self,
        delta: i32,
        dx: i32,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
        let mut sent = false;
        for (button, steps) in [scroll_steps(delta), horizontal_scroll_steps(dx)] {
            for _ in 0..steps {
                if cancel.is_cancelled() {
                    return Ok(if sent {
                        InjectOutcome::Applied
                    } else {
                        InjectOutcome::Cancelled
                    });
                }
                self.button(button, true)?;
                sent = true;
                if cancel.is_cancelled() {
                    // The button is already down; put it up before stopping.
                    let _ = self.button(button, false);
                    return Ok(InjectOutcome::Applied);
                }
                self.button(button, false)?;
            }
        }
        Ok(if sent || !cancel.is_cancelled() {
            InjectOutcome::Applied
        } else {
            InjectOutcome::Cancelled
        })
    }

    /// Whether the display's current keyboard map can inject this keysym
    /// without rewriting it.
    ///
    /// Local control uses this same answer both to admit an event and to pick
    /// its keycode. A keysym above the map's second level is refused instead of
    /// borrowing a spare keycode and rewriting the shared keyboard map.
    #[cfg(target_os = "linux")]
    pub(crate) fn supports_key_sym(&self, keysym: u32) -> bool {
        self.key_strokes.contains_key(&keysym)
    }

    /// Rechecks an input route and injects on the same X connection while no
    /// other client can change focus, window hierarchy, or grabs.
    ///
    /// Local control never rewrites the display's keyboard map, so this takes
    /// the no-remap injection path.
    pub(crate) fn inject_with_route(
        &self,
        event: &ControlEvent,
        cancel: &InjectCancel,
        verify: impl FnOnce(&x11rb::rust_connection::RustConnection) -> Result<(), DriverError>,
    ) -> Result<InjectOutcome, DriverError> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        self.connection
            .grab_server()
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .check()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        let _server_grab = ServerGrab(&self.connection);
        verify(&self.connection)?;
        self.inject_without_remap(event, cancel)
    }

    /// Injects one viewer event without ever rewriting the keyboard map.
    ///
    /// Level-zero keysyms use their keycode as it is. A level-one keysym uses
    /// Shift_L unless the viewer already holds Shift, in which case its
    /// keycode is sent as it is and the viewer's Shift stays down.
    fn inject_without_remap(
        &self,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        match event {
            ControlEvent::Pointer { x, y } => {
                if cancel.is_cancelled() {
                    return Ok(InjectOutcome::Cancelled);
                }
                self.fake_motion(*x, *y).map(|()| InjectOutcome::Applied)
            }
            ControlEvent::Button { button, pressed } => {
                if cancel.is_cancelled() {
                    return Ok(InjectOutcome::Cancelled);
                }
                self.button(*button, *pressed)
                    .map(|()| InjectOutcome::Applied)
            }
            ControlEvent::Wheel { delta, dx } => self.wheel(*delta, *dx, cancel),
            ControlEvent::Key { keysym, pressed } => {
                self.key_sym_without_remap(*keysym, *pressed, cancel)
            }
            ControlEvent::Text { text } => {
                self.type_text_without_remap(text, cancel).map(|typed| {
                    if typed == 0 && cancel.is_cancelled() {
                        InjectOutcome::Cancelled
                    } else {
                        InjectOutcome::Applied
                    }
                })
            }
        }
    }

    /// Injects one key event named by a keysym the map's first two levels
    /// produce, without touching the keyboard map.
    fn key_sym_without_remap(
        &self,
        keysym: u32,
        pressed: bool,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        let Some(stroke) = self.key_strokes.get(&keysym).copied() else {
            return Err(DriverError::Refused(
                "the display's keyboard map does not support this keysym".to_owned(),
            ));
        };
        if cancel.is_cancelled() {
            return Ok(InjectOutcome::Cancelled);
        }
        if stroke.shift && !self.shift_is_down()? {
            if cancel.is_cancelled() {
                return Ok(InjectOutcome::Cancelled);
            }
            return self
                .with_shift(|| self.key(stroke.keycode, pressed))
                .map(|()| InjectOutcome::Applied);
        }
        self.key(stroke.keycode, pressed)
            .map(|()| InjectOutcome::Applied)
    }

    /// Types literal text through the first two map levels without remapping.
    ///
    /// Every character is resolved before any key is sent, so text naming a
    /// keysym the map cannot inject is refused with nothing typed. A newline
    /// and a tab name Return and Tab. Any Shift, Control, Alt, or Super the
    /// viewer still holds is put up first so literal text cannot become a
    /// shortcut or a shifted character, and is put back when the text ends;
    /// level-one characters press Shift_L only for their run.
    pub(crate) fn type_text_without_remap(
        &self,
        text: &str,
        cancel: &InjectCancel,
    ) -> Result<usize, DriverError> {
        if cancel.is_cancelled() {
            return Ok(0);
        }
        let keysyms: Vec<u32> = text.chars().map(text_keysym_of).collect();
        if keysyms.is_empty() {
            return Ok(0);
        }
        if cancel.is_cancelled() {
            return Ok(0);
        }
        let strokes: Vec<KeyStroke> = keysyms
            .iter()
            .map(|keysym| {
                self.key_strokes.get(keysym).copied().ok_or_else(|| {
                    DriverError::Refused(
                        "the display's keyboard map does not support this text".to_owned(),
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        if strokes.iter().any(|stroke| stroke.shift) && self.shift_keycode.is_none() {
            return Err(DriverError::Refused(
                "the display's keyboard map has no Shift key".to_owned(),
            ));
        }
        let held_modifiers = self.held_modifier_keycodes()?;
        let mut released = Vec::new();
        let mut failure = None;
        for keycode in &held_modifiers {
            if cancel.is_cancelled() {
                break;
            }
            match self.key(*keycode, false) {
                Ok(()) => released.push(*keycode),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        let mut result = match failure {
            Some(error) => Err(error),
            None => self.type_strokes_without_remap(&strokes, cancel),
        };
        // A cancelled submission came from control ending: leave the keys up
        // and let the release path put up whatever the viewer still holds.
        if !cancel.is_cancelled() {
            for keycode in released.iter().rev() {
                if let Err(error) = self.key(*keycode, true)
                    && result.is_ok()
                {
                    result = Err(error);
                }
            }
        }
        result
    }

    /// Types mapped text literally even when the viewer still holds Control,
    /// Alt, Meta, or Shift; puts those keys up first and restores them after.
    ///
    /// The text is typed through the first two map levels only, so it never
    /// borrows a spare keycode or rewrites the keyboard map.
    pub(crate) fn type_mapped_text_cancellable(
        &self,
        text: &str,
        cancel: &InjectCancel,
    ) -> Result<usize, DriverError> {
        if cancel.is_cancelled() {
            return Ok(0);
        }
        let held = self.held_modifier_keycodes()?;
        let mut released = Vec::with_capacity(held.len());
        let mut failure = None;
        for keycode in &held {
            if cancel.is_cancelled() {
                break;
            }
            match self.key(*keycode, false) {
                Ok(()) => released.push(*keycode),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        let mut result = match failure {
            Some(error) => Err(error),
            None => self.type_text_without_remap(text, cancel),
        };
        // A cancelled submission came from control ending: leave the keys up
        // and let the release path put up whatever the viewer still holds.
        if !cancel.is_cancelled() {
            for keycode in released.iter().rev() {
                if let Err(error) = self.key(*keycode, true)
                    && result.is_ok()
                {
                    result = Err(error);
                }
            }
        }
        result
    }

    /// Types one resolved stroke sequence, holding Shift_L across a run of
    /// level-one characters and restoring every Shift it pressed on failure.
    fn type_strokes_without_remap(
        &self,
        strokes: &[KeyStroke],
        cancel: &InjectCancel,
    ) -> Result<usize, DriverError> {
        let mut typed = 0;
        let mut shift_down = false;
        let mut failure = None;
        for stroke in strokes {
            if cancel.is_cancelled() {
                break;
            }
            if stroke.shift != shift_down {
                let Some(shift) = self.shift_keycode else {
                    failure = Some(DriverError::Refused(
                        "the display's keyboard map has no Shift key".to_owned(),
                    ));
                    break;
                };
                if let Err(error) = self.key(shift, stroke.shift) {
                    failure = Some(error);
                    break;
                }
                shift_down = stroke.shift;
            }
            if cancel.is_cancelled() {
                break;
            }
            if let Err(error) = self.tap_keycode(stroke.keycode) {
                failure = Some(error);
                break;
            }
            typed += 1;
        }
        let mut release_failure = None;
        if shift_down
            && let Some(shift) = self.shift_keycode
            && let Err(error) = self.key(shift, false)
        {
            release_failure = Some(error);
        }
        match (failure, release_failure) {
            (Some(error), _) => Err(error),
            (None, Some(error)) => Err(error),
            (None, None) => Ok(typed),
        }
    }

    /// Presses Shift_L for the short operation, then always releases it.
    fn with_shift<T>(
        &self,
        shifted: impl FnOnce() -> Result<T, DriverError>,
    ) -> Result<T, DriverError> {
        let Some(shift) = self.shift_keycode else {
            return Err(DriverError::Refused(
                "the display's keyboard map has no Shift key".to_owned(),
            ));
        };
        self.key(shift, true)?;
        let result = shifted();
        let released = self.key(shift, false);
        match (result, released) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    /// Whether the viewer currently holds a Shift key on the display.
    fn shift_is_down(&self) -> Result<bool, DriverError> {
        Ok(!self.held_shift_keycodes()?.is_empty())
    }

    /// Returns the Shift keycodes the display currently reports as down.
    fn held_shift_keycodes(&self) -> Result<Vec<u8>, DriverError> {
        self.held_keycodes(&self.shift_keycodes)
    }

    /// Returns which of the named keycodes the display reports as down.
    fn held_keycodes(&self, keycodes: &[u8]) -> Result<Vec<u8>, DriverError> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let reply = self
            .connection
            .query_keymap()
            .map_err(|error| DriverError::Refused(error.to_string()))?
            .reply()
            .map_err(|error| DriverError::Refused(error.to_string()))?;
        Ok(keycodes
            .iter()
            .copied()
            .filter(|keycode| {
                let byte = usize::from(*keycode / 8);
                let bit = 1u8 << (*keycode % 8);
                reply.keys.get(byte).is_some_and(|keys| keys & bit != 0)
            })
            .collect())
    }

    /// The keycodes that produce any keyboard modifier text must not be typed
    /// under: Shift, Control, Alt/Option, and Super/Meta on either side.
    fn modifier_keycodes(&self) -> Vec<u8> {
        const MODIFIERS: [u32; 10] = [
            0xffe1, 0xffe2, 0xffe3, 0xffe4, 0xffe7, 0xffe8, 0xffe9, 0xffea, 0xffeb, 0xffec,
        ];
        let mut keycodes = Vec::new();
        for keysym in MODIFIERS {
            if let Some(keycode) = self.key_strokes.get(&keysym).map(|stroke| stroke.keycode)
                && !keycodes.contains(&keycode)
            {
                keycodes.push(keycode);
            }
        }
        keycodes
    }

    /// Returns the modifier keycodes the display currently reports as down.
    fn held_modifier_keycodes(&self) -> Result<Vec<u8>, DriverError> {
        self.held_keycodes(&self.modifier_keycodes())
    }

    /// Sends one key down and up, releasing it again when its up fails.
    fn tap_keycode(&self, keycode: u8) -> Result<(), DriverError> {
        if let Err(error) = self
            .key(keycode, true)
            .and_then(|()| self.key(keycode, false))
        {
            let _ = self.key(keycode, false);
            return Err(error);
        }
        Ok(())
    }

    /// Injects one key event named by its keysym.
    ///
    /// A key event carries a keycode, not a keysym. The display's own keyboard
    /// map is the authority: the first-level keycode whose keysym matches is
    /// used as it is. A keysym the first level cannot produce borrows a spare
    /// keycode for this event alone, remapped and restored by the same rules
    /// [`type_text`](Self::type_text) uses for a whole string.
    pub fn key_sym(&self, keysym: u32, pressed: bool) -> Result<(), DriverError> {
        self.key_sym_inner(keysym, pressed, None).map(|_| ())
    }

    /// Presses or releases one keysym, stopping before sending when cancelled.
    fn key_sym_inner(
        &self,
        keysym: u32,
        pressed: bool,
        cancel: Option<&InjectCancel>,
    ) -> Result<InjectOutcome, DriverError> {
        if cancel.is_some_and(InjectCancel::is_cancelled) {
            return Ok(InjectOutcome::Cancelled);
        }
        let keyboard = self.keyboard_for(&[keysym])?;
        if cancel.is_some_and(InjectCancel::is_cancelled) {
            let _ = self.release_remap(&keyboard.borrowed);
            return Ok(InjectOutcome::Cancelled);
        }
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
        self.release_remap(&keyboard.borrowed)?;
        Ok(InjectOutcome::Applied)
    }

    /// Types text by borrowing spare keycodes in batches the spares can cover.
    ///
    /// XTest carries keycodes, not characters. A character the keyboard map
    /// cannot produce is remapped before the first synthetic key of its batch,
    /// so the application sees one map update per batch instead of one per
    /// character (measured: remapping per character garbles the text).
    ///
    /// A long string can name more distinct unmapped characters than the
    /// display has spare keycodes. Each batch borrows at most one spare per
    /// distinct unmapped keysym in it, so such a string types in several
    /// batches, each resolved before any of its own keys is sent and restored
    /// before the next begins. Earlier batches stay typed when a later batch
    /// cannot be resolved or a key event fails, so the call returns an error
    /// rather than a smaller success; only a batch that cannot resolve sends
    /// none of its keys. A string with no spares to borrow uses the
    /// single-batch rules, so an unmapped character is refused with nothing
    /// typed.
    pub fn type_text(&self, text: &str) -> Result<usize, DriverError> {
        self.type_text_cancellable(text, &InjectCancel::new())
    }

    /// Types text after putting up every held modifier key.
    ///
    /// A viewer can still hold Shift, Control, Alt, or Super while a text
    /// submission arrives (a sticky modifier, an IME, a password fill). Typing
    /// under them turns literal text into shortcuts or shifted characters, so
    /// every held modifier goes up first. When the submission is not
    /// cancelled the modifiers are put back afterwards, leaving the desktop as
    /// found for the viewer; when it was cancelled because control ended, the
    /// keys stay up and the caller's release cleanup owns them.
    ///
    /// Cancellation stops between characters and between batches: the
    /// characters already typed stay typed, the rest are never sent, and the
    /// borrowed keyboard map is restored.
    pub(crate) fn type_text_cancellable(
        &self,
        text: &str,
        cancel: &InjectCancel,
    ) -> Result<usize, DriverError> {
        if cancel.is_cancelled() {
            return Ok(0);
        }
        let keysyms: Vec<u32> = text.chars().map(text_keysym_of).collect();
        if keysyms.is_empty() {
            return Ok(0);
        }
        let held = self.held_modifier_keycodes()?;
        let mut released = Vec::with_capacity(held.len());
        let mut failure = None;
        for keycode in &held {
            if cancel.is_cancelled() {
                break;
            }
            match self.key(*keycode, false) {
                Ok(()) => released.push(*keycode),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        let mut result = match failure {
            Some(error) => Err(error),
            None => self.type_keysyms_cancellable(&keysyms, cancel),
        };
        // A cancelled submission came from control ending: leave the modifiers
        // up and let the release path put up whatever the viewer still holds.
        if !cancel.is_cancelled() {
            for keycode in released.iter().rev() {
                if let Err(error) = self.key(*keycode, true)
                    && result.is_ok()
                {
                    result = Err(error);
                }
            }
        }
        result
    }

    /// Types resolved keysyms, borrowing spares in batches and stopping at a
    /// cancellation boundary.
    fn type_keysyms_cancellable(
        &self,
        keysyms: &[u32],
        cancel: &InjectCancel,
    ) -> Result<usize, DriverError> {
        if cancel.is_cancelled() {
            return Ok(0);
        }
        if self.spare_keycodes.is_empty() {
            let mut settle_budget = REMAP_SETTLE_BUDGET;
            let keyboard = self.keyboard_for(keysyms)?;
            if cancel.is_cancelled() {
                self.release_remap(&keyboard.borrowed)?;
                return Ok(0);
            }
            return self.type_keycodes_cancellable(&keyboard, cancel, &mut settle_budget);
        }
        let mut typed = 0;
        let mut settle_budget = REMAP_SETTLE_BUDGET;
        for batch in text_batches(keysyms, &self.by_keysym, self.spare_keycodes.len()) {
            if cancel.is_cancelled() {
                break;
            }
            let keyboard = self.keyboard_for(batch)?;
            if cancel.is_cancelled() {
                self.release_remap(&keyboard.borrowed)?;
                break;
            }
            typed += self.type_keycodes_cancellable(&keyboard, cancel, &mut settle_budget)?;
        }
        Ok(typed)
    }

    /// Sends one resolved keyboard's key events and restores what it borrowed.
    ///
    /// Cancellation stops between keycodes; the return value counts the
    /// characters actually sent.
    fn type_keycodes_cancellable(
        &self,
        keyboard: &Keyboard,
        cancel: &InjectCancel,
        settle_budget: &mut Duration,
    ) -> Result<usize, DriverError> {
        let mut typed = 0;
        for keycode in &keyboard.keycodes {
            if cancel.is_cancelled() {
                break;
            }
            if let Err(error) = self.tap_keycode(*keycode) {
                let _ = self.release_remap(&keyboard.borrowed);
                return Err(error);
            }
            typed += 1;
        }
        // A client translates a key event against its own copy of the
        // keyboard map, and learns about a change through MappingNotify
        // asynchronously. Keep the borrowed keysyms until the events just sent
        // have been translated; restoring at once can clear a keysym before a
        // slow client reads it, and that character is lost. A client that is
        // still processing the previous batch when the next one is installed
        // reads it against the wrong map and drops or repeats characters, so
        // the wait covers a slow client under the test suite's load (measured:
        // a 220-key text lost and repeated mid-text characters on the `main`
        // Tests job, where the browser trailed the driver by about half a
        // second). This is a bounded mitigation; the deterministic fix needs
        // client-acknowledged input and is tracked separately. The per-call
        // budget keeps a schema-valid long text under the remote action
        // timeout by falling back to the previous settle once it is spent.
        // A cancelled submission that typed nothing owes no client settle:
        // the keys were never sent, so waiting would only delay control
        // release.
        if !keyboard.borrowed.is_empty() && (typed > 0 || !cancel.is_cancelled()) {
            std::thread::sleep(take_remap_settle(settle_budget));
        }
        self.release_remap(&keyboard.borrowed)?;
        Ok(typed)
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
        neha_computer::picture::map_to_display(
            (x, y),
            neha_computer::picture::fit(u32::from(self.width), u32::from(self.height)),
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
    let display = display.to_owned();
    loop {
        let display = display.clone();
        // Reading the display and encoding a frame are both blocking CPU/I/O;
        // a blank frame is refused from its raw pixels before any JPEG encode.
        let picture =
            tokio::task::spawn_blocking(move || -> Result<Option<Picture>, DriverError> {
                let (rgb, width, height) =
                    with_shared_driver(&display, |error| error, |driver| driver.raw_rgb())?;
                if neha_computer::picture::is_rgb_blank(&rgb) {
                    return Ok(None);
                }
                Ok(Some(neha_computer::picture::encode_picture_owned(
                    rgb, width, height,
                )?))
            })
            .await
            .map_err(|error| {
                DriverError::Refused(format!("the screen capture task did not finish: {error}"))
            })??;
        if let Some(picture) = picture {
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
    pub fn inject(&self, event: ControlEvent) -> Result<(), DriverError> {
        self.inject_cancellable(&event, &InjectCancel::new())
            .map(|_| ())
    }

    /// A machine without an X server injects no viewer input.
    pub(crate) fn inject_cancellable(
        &self,
        _event: &ControlEvent,
        _cancel: &InjectCancel,
    ) -> Result<InjectOutcome, DriverError> {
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
    use neha_computer::channel::ControlEvent;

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
        assert_eq!(super::text_keysym_of('a'), 0x61);
        assert_eq!(super::text_keysym_of('世'), 0x0100_4e16);
        assert_eq!(super::text_keysym_of('\n'), 0xff0d);
        assert_eq!(super::text_keysym_of('\t'), 0xff09);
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
        assert_eq!(super::horizontal_scroll_steps(0), (7, 0));
        assert_eq!(super::horizontal_scroll_steps(1), (7, 1));
        assert_eq!(super::horizontal_scroll_steps(-1), (6, 1));
        assert_eq!(super::horizontal_scroll_steps(100), (7, 10));
        assert_eq!(super::horizontal_scroll_steps(-100), (6, 10));
        assert_eq!(super::horizontal_scroll_steps(i32::MIN), (6, 10));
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
        held.record(ControlEvent::Wheel { delta: 2, dx: 0 });
        held.record(ControlEvent::Text {
            text: "a password".to_owned(),
        });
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

    #[test]
    fn long_text_borrows_the_spares_in_batches_that_fit_the_keyboard() {
        let by_keysym = std::collections::HashMap::from([(0x61, 38)]);
        let keysyms = [0x61, 0x0100_4e16, 0x0100_4e17, 0x0100_4e16, 0x0100_4e18];
        let batches = super::text_batches(&keysyms, &by_keysym, 2);
        assert_eq!(
            batches,
            vec![&keysyms[..4], &keysyms[4..]],
            "a repeated unmapped keysym shares a spare, and the third distinct one starts a new batch"
        );
        assert_eq!(
            batches
                .iter()
                .flat_map(|batch| batch.iter())
                .copied()
                .collect::<Vec<_>>(),
            keysyms
        );
        // An all-mapped string stays one batch even with no spare.
        assert_eq!(
            super::text_batches(&[0x61, 0x61], &by_keysym, 0),
            vec![&[0x61, 0x61][..]]
        );
        // With no spare an unmapped keysym is its own batch, which resolution
        // refuses before any remap.
        assert_eq!(
            super::text_batches(&[0x61, 0x0100_4e16], &by_keysym, 0),
            vec![&[0x61][..], &[0x0100_4e16][..]]
        );
    }

    #[test]
    fn local_key_strokes_name_only_the_first_two_levels() {
        // Each keycode carries three keysyms: level 0, level 1, and a level 2
        // symbol that Local injection must not treat as available by itself.
        let keysyms = [
            0x61,
            0x41,
            0x0100_4e16, // keycode 38: a / A / 世
            0x31,
            0x21,
            0, // keycode 39: 1 / !
            0xffe1,
            0xffe1,
            0, // keycode 40: Shift_L
            0xffe2,
            0xffe2,
            0, // keycode 41: Shift_R
            0,
            0,
            0, // keycode 42: spare
            0x62,
            0x61,
            0, // keycode 43: b / a
        ];
        let layout = super::parse_keyboard_layout(38, 3, &keysyms);
        assert_eq!(
            layout.key_strokes.get(&0x61),
            Some(&super::KeyStroke {
                keycode: 38,
                shift: false,
            }),
            "a level-zero keycode wins over another key's level-one keysym"
        );
        assert_eq!(
            layout.key_strokes.get(&0x41),
            Some(&super::KeyStroke {
                keycode: 38,
                shift: true,
            })
        );
        assert_eq!(
            layout.key_strokes.get(&0x21),
            Some(&super::KeyStroke {
                keycode: 39,
                shift: true,
            })
        );
        assert!(
            !layout.key_strokes.contains_key(&0x0100_4e16),
            "a level-two keysym is not injectable without a remap"
        );
        assert_eq!(layout.shift_keycode, Some(40));
        assert_eq!(layout.shift_keycodes, vec![40, 41]);
        assert_eq!(layout.spare_keycodes, vec![42]);
        assert_eq!(layout.by_keysym.get(&0x61), Some(&38));
        assert!(!layout.by_keysym.contains_key(&0x41));
    }

    #[test]
    fn remap_settles_have_a_total_budget() {
        let mut budget = super::REMAP_SETTLE_BUDGET;
        let mut full_settles = 0;
        while budget >= super::REMAP_SETTLE {
            assert_eq!(super::take_remap_settle(&mut budget), super::REMAP_SETTLE);
            full_settles += 1;
        }
        assert!(full_settles > 0);
        assert_eq!(
            super::take_remap_settle(&mut budget),
            super::REMAP_SETTLE_FALLBACK,
            "a spent budget falls back to the previous bounded settle"
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn process_group_checks_reject_invalid_ids_and_match_only_the_real_group() {
        assert!(!super::process_in_group(0, 0));
        assert!(!super::process_in_group(0, 1));
        assert!(!super::process_in_group(1, 0));
        assert!(
            !super::process_in_group(u32::MAX, 1),
            "an X property past pid_t::MAX must not wrap"
        );
        assert!(
            !super::process_in_group(1, u32::MAX),
            "a group past pid_t::MAX must not wrap"
        );
        let pid = std::process::id();
        // SAFETY: getpgid(0) asks for the calling process's own group.
        let group = libc::pid_t::try_from(unsafe { libc::getpgid(0) })
            .expect("the test process has a positive group");
        assert!(group > 0);
        assert!(super::process_in_group(pid, group as u32));
        assert!(
            !super::process_in_group(pid, group.wrapping_add(1) as u32),
            "a different group does not match"
        );
    }
}
