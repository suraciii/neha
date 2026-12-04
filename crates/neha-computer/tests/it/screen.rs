//! The desktop a Hosted Computer keeps for each Bot, against a real X server.
//!
//! These tests need the programs a Hosted Computer's image carries: `Xvnc`,
//! `openbox`, and `chromium`. A machine without them skips them, so a
//! developer's laptop and the gate both stay honest about what they ran.

use std::path::Path;
use std::time::Duration;

use neha_computer::channel::ControlEvent;
use neha_computer::screen::{DesktopSettings, Desktops, ScreenAddress};
use neha_computer::screen_backend::{LocalScreen, ScreenBackend, ScreenOutput};
use neha_computer::screen_driver::ScreenCommand;
use neha_computer::screen_driver::keysym_of;
use neha_computer::{Pointer, ScreenDriver};

/// Returns whether this machine has a program on its path.
fn present(program: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Writes an executable script and returns its path.
fn script(path: &Path, contents: &str) -> std::path::PathBuf {
    std::fs::write(path, contents).expect("the script is written");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    path.to_owned()
}

/// Returns the programs a desktop can run here, or nothing when this machine
/// cannot run one.
///
/// The browser is whichever X client the machine provides: a gate image has no
/// browser, so an `xterm` stands in for it and the test still proves that a
/// screen connects, shows a window, and answers a viewer.
fn desktop_programs(root: &Path) -> Option<(String, String, String)> {
    if !present("Xvnc") || !present("openbox") {
        return None;
    }
    if present("chromium") {
        return Some((
            "Xvnc".to_owned(),
            "openbox".to_owned(),
            "chromium".to_owned(),
        ));
    }
    // A terminal does not take Chromium's flags, so a wrapper ignores them and
    // the desktop still has a window that stays up.
    present("xterm").then(|| {
        let wrapper = script(
            &root.join("browser.sh"),
            "#!/bin/sh\nexec xterm -bg white -fg black -e sleep 600\n",
        );
        (
            "Xvnc".to_owned(),
            "openbox".to_owned(),
            wrapper.to_string_lossy().into_owned(),
        )
    })
}

fn settings(display: u16, programs: &(String, String, String)) -> DesktopSettings {
    DesktopSettings {
        server: programs.0.clone(),
        window_manager: programs.1.clone(),
        browser: programs.2.clone(),
        displays: display..=display,
        geometry: "640x480".to_owned(),
        frame_rate: 5,
        ..DesktopSettings::default()
    }
}

#[tokio::test]
async fn a_desktop_serves_a_view_only_vnc_screen() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    let desktops = Desktops::new(root.path(), settings(93, &programs));
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    assert_eq!(address, ScreenAddress::of(93));

    // Use this disposable display as the Local daemon's session. No process
    // environment is changed, and no input reaches the developer's desktop.
    assert!(!LocalScreen::new(None).supports_screen());
    assert!(!LocalScreen::new(Some("invalid-display".into())).supports_screen());
    let local = LocalScreen::new(Some(format!(":{}", address.display)));
    assert!(local.supports_screen());
    let ScreenOutput::Picture(picture) = local
        .perform("bot-1", &ScreenCommand::Screenshot)
        .await
        .unwrap()
    else {
        panic!("a Local X11 screenshot carries pixels");
    };
    assert_eq!((picture.display_width, picture.display_height), (640, 480));
    assert!(local.watch("bot-1").await.is_err());
    assert!(
        local
            .inject("bot-1", &[ControlEvent::Pointer { x: 0, y: 0 }])
            .is_err()
    );

    // The VNC server speaks first: a screen that hovers is a screen a viewer
    // can watch.
    let mut stream = tokio::net::TcpStream::connect(address.vnc)
        .await
        .expect("the VNC port answers");
    let mut banner = [0u8; 12];
    tokio::io::AsyncReadExt::read_exact(&mut stream, &mut banner)
        .await
        .expect("the desktop greets a viewer");
    assert_eq!(&banner, b"RFB 003.008\n");

    // The desktop works in the Bot's own directory. Its browser is told to
    // keep its profile there too, which the unit test beside the command
    // asserts; a gate image's real browser may be confined away from the host
    // path, so this test does not read the directory.
    assert!(root.path().join("bot-1").is_dir());

    desktops.stop("bot-1").await;
    assert!(desktops.address("bot-1").is_none());
    assert!(
        !std::path::Path::new(&format!("/tmp/.X{}-lock", address.display)).exists(),
        "a stopped desktop leaves no display lock"
    );
    assert!(
        !std::path::Path::new(&format!("/tmp/.X11-unix/X{}", address.display)).exists(),
        "a stopped desktop leaves no display socket"
    );
    assert!(
        tokio::net::TcpStream::connect(address.vnc).await.is_err(),
        "a stopped desktop serves nothing"
    );
}

#[tokio::test]
async fn a_screenshot_waits_for_its_browser_window() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    // Chromium on a gate image may be a restricted snap that cannot open a
    // window in this test; a real X client still proves the wait.
    if !present("xterm") {
        eprintln!("skipped: this machine has no X client to delay");
        return;
    }
    let browser = root.path().join("delayed-browser.sh");
    script(
        &browser,
        "#!/bin/sh\nsleep 2\nexec xterm -bg white -fg black -e sleep 600\n",
    );
    let mut settings = settings(92, &programs);
    settings.browser = browser.to_string_lossy().into_owned();
    let desktops = Desktops::new(root.path(), settings);

    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let started = std::time::Instant::now();
    let picture = neha_computer::screen_driver::picture_when_ready(
        &format!(":{}", address.display),
        Duration::from_secs(20),
    )
    .await
    .expect("a painted browser frame appears");
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "the screenshot waits for the browser window"
    );
    assert!(!picture.is_blank(), "the screenshot is not the empty frame");
    assert!(root.path().join("bot-1").is_dir());

    desktops.stop("bot-1").await;
    assert!(desktops.address("bot-1").is_none());
    assert!(
        tokio::net::TcpStream::connect(address.vnc).await.is_err(),
        "a stopped desktop serves nothing"
    );
}

#[tokio::test]
async fn a_bot_reads_its_screen_and_moves_the_pointer_on_it() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    let desktops = Desktops::new(root.path(), settings(89, &programs));
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");

    // The Bot reads the desktop as a picture: a JPEG of the display's size.
    let driver = ScreenDriver::open(&format!(":{}", address.display)).expect("the display opens");
    assert_eq!(driver.size(), (640, 480));
    let picture = driver.picture().expect("the screen is read");
    assert_eq!((picture.width, picture.height), (640, 480));
    assert_eq!(&picture.bytes[..2], &[0xff, 0xd8], "JPEG start of image");
    assert!(picture.bytes.len() < 256 * 1024);

    // A coordinate the Bot saw in the picture is where the pointer goes.
    // The picture and the display are the same size here, so a coordinate
    // the Bot answers with is the coordinate the pointer lands on.
    for (x, y) in [(100u32, 50u32), (200, 100), (300, 200)] {
        driver
            .pointer(Pointer::Move { x, y })
            .expect("the pointer moves");
        assert_eq!(
            driver.pointer_position().expect("the pointer is read"),
            (x as u16, y as u16),
            "the pointer landed where the Bot saw the thing"
        );
    }
    driver
        .pointer(Pointer::Click {
            x: 100,
            y: 50,
            button: 1,
            count: 1,
        })
        .expect("the click lands");
    driver
        .pointer(Pointer::Scroll {
            x: 100,
            y: 50,
            delta: -1,
        })
        .expect("the wheel turns");
    // Holding and releasing the left button is two actions, not a click.
    driver
        .pointer(Pointer::Press {
            x: 100,
            y: 50,
            button: 1,
        })
        .expect("the button presses");
    driver
        .pointer(Pointer::Release { button: 1 })
        .expect("the button releases");

    // Text the desktop's keyboard map cannot produce is typed by borrowing
    // spare keycodes once for the whole string.
    let text = "Hello, 世界!";
    assert_eq!(
        driver.type_text(text).expect("the text types"),
        text.chars().count()
    );
    driver.key_chord("ctrl+l").expect("the chord presses");
    driver.key_chord("Enter").expect("a named key presses");

    desktops.stop("bot-1").await;
}

#[tokio::test]
async fn one_computer_serves_two_bots_on_two_displays() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    let desktops = Desktops::new(
        root.path(),
        DesktopSettings {
            displays: 94..=95,
            ..settings(94, &programs)
        },
    );
    let first = desktops.ensure("bot-1").await.expect("the first desktop");
    let second = desktops.ensure("bot-2").await.expect("the second desktop");
    assert_ne!(first.display, second.display);
    // The same Bot asks again and keeps the desktop it already has.
    assert_eq!(desktops.ensure("bot-1").await.expect("served"), first);
    desktops.shutdown().await;
}

#[tokio::test]
async fn a_desktop_that_cannot_start_is_reported_and_serves_nothing() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    // A program that exits at once stands in for a machine without an X server.
    let missing = std::env::temp_dir().join(format!("neha-screen-missing-{}", std::process::id()));
    std::fs::write(&missing, "#!/bin/sh\nexit 0\n").expect("the script is written");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&missing, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let settings = DesktopSettings {
        server: missing.to_string_lossy().into_owned(),
        window_manager: missing.to_string_lossy().into_owned(),
        browser: missing.to_string_lossy().into_owned(),
        displays: 96..=96,
        ready_limit: Duration::from_millis(300),
        ..DesktopSettings::default()
    };
    let desktops = Desktops::new(root.path(), settings);
    let error = desktops.ensure("bot-1").await.expect_err("no X server");
    assert!(error.to_string().contains("did not start"), "{error}");
    assert!(desktops.address("bot-1").is_none());
    let _ = std::fs::remove_file(missing);
}

/// Returns the desktop's whole keyboard mapping, level for level.
fn keyboard_mapping(display: &str) -> Vec<u32> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;

    let (connection, _) = x11rb::connect(Some(display)).expect("the display opens");
    let setup = connection.setup();
    let count = setup.max_keycode - setup.min_keycode + 1;
    let mapping = connection
        .get_keyboard_mapping(setup.min_keycode, count)
        .expect("the keyboard map is asked for")
        .reply()
        .expect("the keyboard map is read");
    mapping.keysyms
}

/// Returns the window a desktop's client shows, when the window tree has one.
///
/// The desktop starts the client as its browser; the test needs the client
/// itself, so the window is found through the window manager's tree rather than
/// assumed to be a child of the root.
fn client_window(connection: &x11rb::rust_connection::RustConnection, root: u32) -> Option<u32> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let mut queue = vec![root];
    for _ in 0..3 {
        let mut next = Vec::new();
        for window in queue {
            let tree = connection
                .query_tree(window)
                .expect("the window tree is asked for")
                .reply()
                .expect("the window tree is read");
            for child in tree.children {
                let class = connection
                    .get_property(false, child, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)
                    .expect("the window class is asked for")
                    .reply();
                if let Ok(class) = class
                    && String::from_utf8_lossy(&class.value).contains("XTerm")
                {
                    return Some(child);
                }
                next.push(child);
            }
        }
        queue = next;
    }

    None
}

/// Focuses the desktop's client, so the keys the driver sends reach its shell.
///
/// The desktop answers as soon as its VNC port is up, so the client may still
/// be being mapped; this waits until the client is viewable before focusing
/// it, because a focus request for an unmapped window is refused.
fn focus_client(display: &str) {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, InputFocus, MapState};

    let (connection, screen) = x11rb::connect(Some(display)).expect("the display opens");
    let root = connection.setup().roots[screen].root;
    for _ in 0..400 {
        if let Some(window) = client_window(&connection, root)
            && let Ok(attributes) = connection
                .get_window_attributes(window)
                .expect("the window attributes are asked for")
                .reply()
            && attributes.map_state == MapState::VIEWABLE
            && connection
                .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)
                .expect("the focus is asked for")
                .check()
                .is_ok()
        {
            connection.flush().expect("the focus is flushed");
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("the desktop never focused its xterm");
}

/// Waits until the receiving client's shell is ready for input.
///
/// The client is only fully started once its child runs; typing while it is
/// still initializing would race its first keyboard-map refresh.
async fn await_ready(path: &Path) {
    for _ in 0..400 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the receiving client never started");
}

/// Waits for a client to write `count` lines and returns the last one.
async fn written_line(path: &Path, count: usize) -> String {
    for _ in 0..400 {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.lines().count() >= count
        {
            return text
                .lines()
                .nth(count - 1)
                .expect("the line has been read")
                .to_owned();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "the client did not write line {count}: {:?}",
        std::fs::read_to_string(path)
    );
}

#[tokio::test]
async fn a_typing_client_receives_the_text_and_keeps_its_keyboard_map() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(desktop) = typing_desktop(root.path(), 60..=79).await else {
        eprintln!("skipped: this machine has no Xvnc, window manager, or xterm");
        return;
    };
    let before = keyboard_mapping(&desktop.display);

    // Upper case, punctuation, and characters this keyboard map has no keysym
    // for: the driver borrows spare keycodes for the whole line.
    let text = "Hello, 世界!";
    assert_eq!(
        desktop.driver.type_text(text).expect("the text types"),
        text.chars().count()
    );
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 1).await, text);
    assert_eq!(
        keyboard_mapping(&desktop.display),
        before,
        "typing must leave the keyboard map exactly as it found it"
    );

    // A second call relies on the map the first one restored.
    let text = "Again, 世界!";
    assert_eq!(
        desktop
            .driver
            .type_text(text)
            .expect("the second text types"),
        text.chars().count()
    );
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 2).await, text);
    assert_eq!(keyboard_mapping(&desktop.display), before);

    desktop.desktops.stop("bot-1").await;
}

#[tokio::test]
async fn viewer_input_reaches_the_desktop_and_keeps_its_keyboard_map() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(desktop) = typing_desktop(root.path(), 40..=59).await else {
        eprintln!("skipped: this machine has no Xvnc, window manager, or xterm");
        return;
    };
    let before = keyboard_mapping(&desktop.display);

    // A viewer's pointer coordinates are the display's own, so the point it
    // sends is the point the pointer lands on: no picture scaling applies.
    for (x, y) in [(120u16, 80u16), (300, 200)] {
        desktop
            .driver
            .inject(ControlEvent::Pointer { x, y })
            .expect("the viewer's pointer moves");
        assert_eq!(
            desktop
                .driver
                .pointer_position()
                .expect("the pointer is read"),
            (x, y),
            "the pointer landed where the viewer pointed"
        );
    }
    // A button press and its release are two events, not a click.
    desktop
        .driver
        .inject(ControlEvent::Button {
            button: 1,
            pressed: true,
        })
        .expect("the viewer presses the button");
    desktop
        .driver
        .inject(ControlEvent::Button {
            button: 1,
            pressed: false,
        })
        .expect("the viewer releases the button");
    desktop
        .driver
        .inject(ControlEvent::Wheel { delta: -1 })
        .expect("the viewer turns the wheel");

    // Keys arrive by keysym: letters the display's first-level map produces,
    // and a symbol it cannot, which borrows a spare keycode for the event.
    let mut keysym_typed = String::new();
    for character in ['h', 'i', '!'] {
        keysym_typed.push(character);
        let keysym = keysym_of(character);
        for pressed in [true, false] {
            desktop
                .driver
                .inject(ControlEvent::Key { keysym, pressed })
                .expect("the viewer's key event is injected");
        }
    }
    let keysym = keysym_of('\n');
    desktop
        .driver
        .inject(ControlEvent::Key {
            keysym,
            pressed: true,
        })
        .expect("the viewer presses Enter");
    desktop
        .driver
        .inject(ControlEvent::Key {
            keysym,
            pressed: false,
        })
        .expect("the viewer releases Enter");
    assert_eq!(written_line(&desktop.received, 1).await, keysym_typed);
    assert_eq!(
        keyboard_mapping(&desktop.display),
        before,
        "a viewer's key events must leave the keyboard map exactly as they found it"
    );

    desktop.desktops.stop("bot-1").await;
}

/// A desktop whose terminal runs a client that writes each line it reads to a
/// file, so a test can assert what the desktop's keyboard actually produced.
struct TypingDesktop {
    desktops: Desktops,
    driver: ScreenDriver,
    display: String,
    /// The file the terminal's client appends each line it reads to.
    received: std::path::PathBuf,
}

/// Starts a desktop running the receiving client, or returns `None` when this
/// machine cannot run the desktop's programs.
async fn typing_desktop(
    root: &Path,
    displays: std::ops::RangeInclusive<u16>,
) -> Option<TypingDesktop> {
    if !present("Xvnc") || !present("openbox") || !present("xterm") {
        return None;
    }
    // The client reads one line at a time and appends it to this file: what it
    // writes is what the desktop's keyboard events actually produced.
    let received = root.join("received.txt");
    let ready = root.join("ready.txt");
    let receiver = script(
        &root.join("receiver.sh"),
        &format!(
            "#!/bin/sh\nprintf ready > '{}'\nwhile IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done\n",
            ready.display(),
            received.display()
        ),
    );
    // The desktop starts its browser with Chromium's flags; the wrapper ignores
    // them and starts the receiving client instead. The locale is what makes
    // the client decode the keysyms as characters.
    let browser = script(
        &root.join("browser.sh"),
        &format!(
            // The window manager must be serving before the client creates
            // its window: a client that maps while the manager initializes is
            // never reparented or shown on this X server.
            "#!/bin/sh\nsleep 1\nLANG=C.UTF-8\nexport LANG\nexec xterm -e '{}'\n",
            receiver.display()
        ),
    );
    let desktops = Desktops::new(
        root,
        DesktopSettings {
            server: "Xvnc".to_owned(),
            window_manager: "openbox".to_owned(),
            browser: browser.to_string_lossy().into_owned(),
            // A range rather than one number: a desktop left behind by a
            // panicking run must not turn every later run of this test red.
            displays,
            geometry: "640x480".to_owned(),
            frame_rate: 5,
            ..DesktopSettings::default()
        },
    );
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let display = format!(":{}", address.display);
    let driver = ScreenDriver::open(&display).expect("the display opens");
    focus_client(&display);
    await_ready(&ready).await;

    Some(TypingDesktop {
        desktops,
        driver,
        display,
        received,
    })
}
