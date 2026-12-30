//! The desktop a Hosted Computer keeps for each Bot, against a real X server.
//!
//! These tests need the programs a Hosted Computer's image carries: `Xvnc`,
//! `openbox`, and `chromium`. A machine without them skips them, so a
//! developer's laptop and the gate both stay honest about what they ran.

use std::path::Path;
use std::time::Duration;

use neha::record::ScreenGeometry;
use neha_computer::channel::ControlEvent;
use neha_computer_daemon::screen::{DesktopSettings, Desktops, ScreenAddress};
use neha_computer_daemon::screen_backend::{
    InjectCancel, InjectError, InjectOutcome, LocalScreen, ScreenBackend, ScreenOutput,
};
use neha_computer_daemon::screen_driver::ScreenCommand;
use neha_computer_daemon::screen_driver::keysym_of;
use neha_computer_daemon::{Pointer, ScreenDriver};

/// Returns whether this machine has a program on its path.
fn present(program: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .is_ok_and(|output| output.status.success())
}

/// One OS-locked display-number reservation file, released on drop.
struct DisplayReservation {
    path: std::path::PathBuf,
    _lock: std::fs::File,
}

impl Drop for DisplayReservation {
    fn drop(&mut self) {
        // Unlink while the flock is still held so a concurrent opener cannot
        // lock this inode and race against our removal.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A block of display numbers the host is not using, reserved for one test.
///
/// A fixed number such as `:40` turns a test red on a machine that already
/// runs an X server there, so tests scan high numbers whose lock, X11 socket,
/// and private RFB socket are absent, and reserve them until the guard drops.
struct TestDisplays {
    range: std::ops::RangeInclusive<u16>,
    _reservations: Vec<DisplayReservation>,
}

impl TestDisplays {
    fn new(width: u16) -> Self {
        assert!(width > 0, "a display block has at least one number");
        let mut start = 200u16;
        while let Some(end) = start.checked_add(width - 1) {
            let mut reservations = Vec::new();
            let mut available = true;
            for display in start..=end {
                match reserve_display(display) {
                    Some(reservation) => reservations.push(reservation),
                    None => {
                        available = false;
                        break;
                    }
                }
            }
            if available {
                return Self {
                    range: start..=end,
                    _reservations: reservations,
                };
            }
            drop(reservations);
            let Some(next) = end.checked_add(1) else {
                break;
            };
            start = next;
        }
        panic!("the host has no free block of {width} display numbers");
    }

    fn range(&self) -> std::ops::RangeInclusive<u16> {
        self.range.clone()
    }
}

/// Reserves one display number, or returns `None` when the host or another
/// test already holds it.
fn reserve_display(display: u16) -> Option<DisplayReservation> {
    use std::os::unix::fs::MetadataExt as _;

    if host_lock_held(display)
        || std::path::Path::new(&format!("/tmp/.X11-unix/X{display}")).exists()
        || std::path::Path::new(&format!("/tmp/neha-vnc-{display}.sock")).exists()
    {
        return None;
    }
    let path = std::path::PathBuf::from(format!("/tmp/neha-test-display-{display}.lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .ok()?;
    if file.try_lock().is_err() {
        return None;
    }
    let file_meta = file.metadata().ok()?;
    let path_meta = std::fs::metadata(&path).ok()?;
    if file_meta.dev() != path_meta.dev() || file_meta.ino() != path_meta.ino() {
        return None;
    }
    Some(DisplayReservation { path, _lock: file })
}

/// Whether a host `/tmp/.X*-lock` names a live server.
fn host_lock_held(display: u16) -> bool {
    match std::fs::read_to_string(format!("/tmp/.X{display}-lock")) {
        Ok(contents) => match contents.trim().parse::<i32>() {
            Ok(pid) => process_alive(pid),
            Err(_) => true,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

#[allow(unsafe_code)]
fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Returns the reason of one unsupported-event refusal.
fn unsupported(error: InjectError) -> String {
    match error {
        InjectError::Unsupported(reason) => reason,
        other => panic!("expected an unsupported event, got {other:?}"),
    }
}

/// Returns the reason of one protected-target refusal.
fn protected(error: InjectError) -> String {
    match error {
        InjectError::Protected(reason) => reason,
        other => panic!("expected a protected target, got {other:?}"),
    }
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

/// Programs for a Local X11 test: uses a small corner `xterm` as the desktop's
/// own window so it stays clear of the external test windows on the 640x480
/// display even on machines that also have Chromium installed.
fn local_test_programs(root: &Path) -> Option<(String, String, String)> {
    if !present("Xvnc") || !present("openbox") || !present("xterm") {
        return None;
    }
    let wrapper = script(
        &root.join("own-browser.sh"),
        "#!/bin/sh\nexec xterm -geometry 20x8+0+250 -bg white -fg black -e sleep 600\n",
    );
    Some((
        "Xvnc".to_owned(),
        "openbox".to_owned(),
        wrapper.to_string_lossy().into_owned(),
    ))
}

fn settings(displays: &TestDisplays, programs: &(String, String, String)) -> DesktopSettings {
    DesktopSettings {
        server: programs.0.clone(),
        window_manager: programs.1.clone(),
        browser: programs.2.clone(),
        ibus: None,
        displays: displays.range(),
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
    let displays = TestDisplays::new(2);
    let desktops = Desktops::new(root.path(), settings(&displays, &programs));
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    assert!(displays.range().contains(&address.display));
    assert_eq!(
        address.vnc_socket,
        ScreenAddress::of(address.display).vnc_socket
    );

    // The screen is a private Unix socket, not a network port: only this
    // user's process can connect, and nothing listens on the display's old
    // TCP port.
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&address.vnc_socket)
            .expect("the RFB socket exists")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "only this user may connect to the screen");
        let port = 5900 + address.display;
        assert!(
            std::net::TcpStream::connect_timeout(
                &format!("127.0.0.1:{port}").parse().expect("an address"),
                Duration::from_millis(200),
            )
            .is_err(),
            "the desktop opens no TCP port"
        );
    }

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
    assert!(
        local
            .inject("bot-1", &[ControlEvent::Pointer { x: 0, y: 0 }])
            .is_err()
    );

    // The daemon's own stream proves the socket belongs to the Xvnc it
    // started, and the VNC server speaks first: a screen that hovers is a
    // screen a viewer can watch.
    let mut stream = desktops
        .watch("bot-1")
        .await
        .expect("the picture stream opens");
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
        !address.vnc_socket.exists(),
        "a stopped desktop leaves no RFB socket"
    );
    assert!(
        tokio::net::UnixStream::connect(&address.vnc_socket)
            .await
            .is_err(),
        "a stopped desktop serves nothing"
    );
}

// The production regression: repeated Bot screen actions must not blacklist
// the private VNC socket, and attach must still receive the healthy banner.
#[tokio::test]
async fn repeated_display_checks_do_not_blacklist_the_vnc_socket() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    let displays = TestDisplays::new(2);
    let desktops = Desktops::new(root.path(), settings(&displays, &programs));
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    for _ in 0..12 {
        assert_eq!(
            desktops
                .display("bot-1")
                .await
                .expect("the cached desktop stays available"),
            address.display
        );
    }
    let (attached, mut stream) = desktops
        .attach("bot-1")
        .await
        .expect("attach succeeds after repeated display checks");
    assert_eq!(attached, address);
    let mut banner = [0u8; 12];
    tokio::io::AsyncReadExt::read_exact(&mut stream, &mut banner)
        .await
        .expect("the desktop greets a viewer");
    assert_eq!(
        &banner, b"RFB 003.008\n",
        "the desktop was not blacklisted by repeated checks"
    );
    desktops.stop("bot-1").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_hosted_desktop_resizes_without_restarting() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    let displays = TestDisplays::new(2);
    let desktops = Desktops::new(
        root.path(),
        DesktopSettings {
            geometry: "1280x800".to_owned(),
            ..settings(&displays, &programs)
        },
    );
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let local = LocalScreen::new(Some(format!(":{}", address.display)));
    let screenshot = |output: ScreenOutput| match output {
        ScreenOutput::Picture(picture) => (picture.display_width, picture.display_height),
        _ => panic!("a screenshot carries pixels"),
    };
    let first = local
        .perform("bot-1", &ScreenCommand::Screenshot)
        .await
        .unwrap();
    assert_eq!(screenshot(first), (1280, 800));

    desktops
        .set_geometry(ScreenGeometry::Hd)
        .await
        .expect("RandR moves the running desktop to HD");
    let enlarged = local
        .perform("bot-1", &ScreenCommand::Screenshot)
        .await
        .unwrap();
    assert_eq!(screenshot(enlarged), (1920, 1080));

    desktops
        .set_geometry(ScreenGeometry::Standard)
        .await
        .expect("RandR moves the running desktop back to Standard");
    let restored = local
        .perform("bot-1", &ScreenCommand::Screenshot)
        .await
        .unwrap();
    assert_eq!(screenshot(restored), (1280, 800));
    assert_eq!(
        desktops.address("bot-1"),
        Some(address),
        "the resize keeps the same desktop"
    );
    desktops.stop("bot-1").await;
}

#[tokio::test]
async fn local_control_verifies_the_receiving_x11_application() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ChangeWindowAttributesAux, ConnectionExt as _, EventMask, GrabMode, GrabStatus, InputFocus,
    };

    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = local_test_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc, window manager, and xterm");
        return;
    };
    let displays = TestDisplays::new(2);
    let desktops = Desktops::new(root.path(), settings(&displays, &programs));
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let display = format!(":{}", address.display);
    // Wait for Neha's own browser window to map before launching external
    // clients so it cannot appear late, steal focus, or stack over them.
    neha_computer_daemon::screen_driver::wait_for_window(&display, Duration::from_secs(20))
        .await
        .expect("the desktop's own window maps before external clients launch");
    let local = LocalScreen::new(Some(display.clone()));
    assert!(
        !local.control_available(),
        "only Neha's own windows are not a controllable target"
    );
    assert!(!LocalScreen::new(Some("invalid-display".into())).control_available());

    let (connection, screen) = x11rb::connect(Some(&display)).expect("the display opens");
    let root_window = connection.setup().roots[screen].root;
    let pid_atom = connection
        .intern_atom(false, b"_NET_WM_PID")
        .expect("the PID atom is interned")
        .reply()
        .expect("the PID atom is read")
        .atom;

    // A real client outside this test's process tree is a valid target. The
    // launching shell exits, so xterm is reparented before it is used.
    let pid_file = root.path().join("external-xterm.pid");
    let launcher = script(
        &root.path().join("external-xterm.sh"),
        &format!(
            "#!/bin/sh\nxterm -geometry 40x10+400+300 -e sleep 600 >/dev/null 2>&1 &\nprintf '%s' $! > '{}'\n",
            pid_file.display()
        ),
    );
    std::process::Command::new(&launcher)
        .env("DISPLAY", &display)
        .status()
        .expect("the external xterm launches");
    let external_pid = std::fs::read_to_string(&pid_file)
        .expect("the external xterm PID is written")
        .parse::<u32>()
        .expect("the external xterm PID is a number");
    let external = tokio::task::spawn_blocking(move || {
        let mut connection = connection;
        for _ in 0..400 {
            if let Some(window) =
                window_with_pid(&mut connection, root_window, pid_atom, external_pid)
            {
                let geometry = connection
                    .get_geometry(window)
                    .expect("the external geometry is asked for")
                    .reply()
                    .expect("the external geometry is read");
                let origin = connection
                    .translate_coordinates(window, root_window, 0, 0)
                    .expect("the external origin is asked for")
                    .reply()
                    .expect("the external origin is read");
                return (
                    connection,
                    window,
                    (
                        origin.dst_x.unsigned_abs() + geometry.width / 2,
                        origin.dst_y.unsigned_abs() + geometry.height / 2,
                    ),
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("the external xterm window never appeared");
    })
    .await
    .expect("the external xterm waiter finishes");
    let (mut connection, external, point) = external;
    assert!(
        local.control_available(),
        "a viewable window with verifiable ownership enables control"
    );

    local
        .inject(
            "bot-1",
            &[ControlEvent::Pointer {
                x: point.0,
                y: point.1,
            }],
        )
        .expect("an external application accepts the pointer");
    let driver = ScreenDriver::open(&display).expect("the display opens");
    assert_eq!(
        driver.pointer_position().expect("the pointer is read"),
        point
    );
    for event in [
        ControlEvent::Button {
            button: 1,
            pressed: true,
        },
        ControlEvent::Button {
            button: 1,
            pressed: false,
        },
        ControlEvent::Wheel { delta: -1, dx: 0 },
    ] {
        local
            .inject("bot-1", &[event])
            .expect("an external application accepts button and wheel input");
    }
    connection
        .set_input_focus(InputFocus::PARENT, external, x11rb::CURRENT_TIME)
        .expect("the external focus is asked for")
        .check()
        .expect("the external focus is set");
    for pressed in [true, false] {
        local
            .inject(
                "bot-1",
                &[ControlEvent::Key {
                    keysym: keysym_of('a'),
                    pressed,
                }],
            )
            .expect("an external application accepts key down and key up");
    }

    // A browser-like receiver grabs the pointer on press. Motion and release
    // while held must follow the saved recipient instead of being rejected by
    // the idle-route grab probe.
    let button_ready = root.path().join("button-ready");
    let button_events = root.path().join("button-events");
    let helper = script(
        &root.path().join("button-helper.sh"),
        &format!(
            "#!/bin/sh\n'{}' --exact screen::x11_button_receiver_helper --ignored >/dev/null 2>&1 &\n",
            std::env::current_exe()
                .expect("the test binary path is read")
                .display()
        ),
    );
    std::process::Command::new(&helper)
        .env("DISPLAY", &display)
        .env("NEHA_TEST_BUTTON_READY", &button_ready)
        .env("NEHA_TEST_BUTTON_EVENTS", &button_events)
        .status()
        .expect("the button receiver launches");
    await_ready(&button_ready).await;
    for event in [
        ControlEvent::Pointer { x: 140, y: 100 },
        ControlEvent::Button {
            button: 1,
            pressed: true,
        },
        ControlEvent::Pointer { x: 160, y: 120 },
        ControlEvent::Button {
            button: 1,
            pressed: false,
        },
    ] {
        local
            .inject("bot-1", &[event])
            .expect("a press-motion-release sequence stays connected");
    }
    assert_eq!(written_line(&button_events, 1).await, "press");
    assert_eq!(written_line(&button_events, 2).await, "release");
    let helper_pid = std::fs::read_to_string(&button_ready).expect("the helper PID is written");
    local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: true,
            }],
        )
        .expect("the helper receives a second press");
    assert_eq!(written_line(&button_events, 3).await, "press");
    driver
        .pointer(Pointer::Move {
            x: u32::from(point.0),
            y: u32::from(point.1),
        })
        .expect("the pointer leaves the grabbing helper");
    local
        .inject(
            "bot-1",
            &[ControlEvent::Pointer {
                x: point.0,
                y: point.1,
            }],
        )
        .expect("held motion may cross another verified application");
    local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect("the release returns to the helper that received the press");
    assert_eq!(written_line(&button_events, 4).await, "release");

    // If the receiver disappears while its button is still down, cleanup keeps
    // blocking. Once the machine releases that physical button, the same
    // cleanup clears the debt without sending a synthetic up anywhere else.
    local
        .inject("bot-1", &[ControlEvent::Pointer { x: 140, y: 100 }])
        .expect("the pointer returns to the helper");
    local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: true,
            }],
        )
        .expect("the helper receives the press that outlives its window");
    assert_eq!(written_line(&button_events, 5).await, "press");
    let helper_window = window_with_pid(
        &mut connection,
        root_window,
        pid_atom,
        helper_pid
            .trim()
            .parse()
            .expect("the helper PID is a number"),
    )
    .expect("the helper window is found");
    let replacement = test_window(&connection, root_window, pid_atom, 150, 20, None);
    let replacement_events =
        ChangeWindowAttributesAux::default().event_mask(EventMask::BUTTON_RELEASE);
    connection
        .change_window_attributes(replacement, &replacement_events)
        .expect("the replacement release mask is selected")
        .check()
        .expect("the replacement release mask is checked");
    connection
        .destroy_window(helper_window)
        .expect("the original receiver is destroyed")
        .check()
        .expect("the original receiver destruction is checked");
    driver
        .pointer(Pointer::Move { x: 200, y: 70 })
        .expect("the pointer moves to the replacement window");
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect_err("a held button with a destroyed recipient keeps cleanup pending");
    let reason = protected(error);
    assert!(reason.contains("owning process"), "{reason}");
    driver
        .pointer(Pointer::Move { x: 600, y: 50 })
        .expect("the pointer moves to the empty root before the local release");
    use x11rb::protocol::xtest::ConnectionExt as _;
    let (release_connection, release_screen) =
        x11rb::connect(Some(&display)).expect("the local release connection opens");
    let release_root = release_connection.setup().roots[release_screen].root;
    release_connection
        .xtest_fake_input(
            x11rb::protocol::xproto::BUTTON_RELEASE_EVENT,
            1,
            0,
            release_root,
            0,
            0,
            0,
        )
        .expect("the local button release is injected by the test")
        .check()
        .expect("the local button release is checked");
    driver
        .pointer(Pointer::Move { x: 200, y: 70 })
        .expect("the pointer returns to the replacement window");
    local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect("an already released physical button clears the stale debt");
    while let Some(event) = connection
        .poll_for_event()
        .expect("the replacement event queue is read")
    {
        assert!(
            !matches!(event, x11rb::protocol::Event::ButtonRelease(_)),
            "the replacement receives no synthetic up"
        );
    }
    local
        .inject(
            "bot-1",
            &[ControlEvent::Pointer {
                x: point.0,
                y: point.1,
            }],
        )
        .expect("the next controller can use the desktop after cleanup settles");

    // Unknown keysyms are refused before the driver can borrow a spare keycode
    // and rewrite the shared keyboard map.
    let before = keyboard_mapping(&display);
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Key {
                keysym: 0xdead_beef,
                pressed: true,
            }],
        )
        .expect_err("an unknown keysym is not injected");
    let reason = unsupported(error);
    assert!(reason.contains("keysym"), "{reason}");
    let mapped: std::collections::HashSet<u32> = before.iter().copied().collect();
    let unmapped = (0x0100_0000..=0x0110_ffff)
        .find(|keysym| !mapped.contains(keysym))
        .expect("the map leaves a Unicode keysym unused");
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Key {
                keysym: unmapped,
                pressed: false,
            }],
        )
        .expect_err("a valid but unmapped keysym is not injected");
    assert!(unsupported(error).contains("keysym"));
    assert_eq!(keyboard_mapping(&display), before);

    // The viewer only sends left, middle and right. Wheel buttons and higher
    // numbered buttons are not safe to infer from the core pointer mask.
    for button in [0, 4, 5, 6, 8, u8::MAX] {
        let error = local
            .inject(
                "bot-1",
                &[ControlEvent::Button {
                    button,
                    pressed: true,
                }],
            )
            .expect_err("an unsupported pointer button is rejected before injection");
        assert!(unsupported(error).contains("button"));
    }

    // A grab held by another X client makes the route unverifyable. The test
    // process is itself protected, so this is the selfPid grab negative case.
    let (grab_connection, grab_screen) =
        x11rb::connect(Some(&display)).expect("the grab connection opens");
    let grab_root = grab_connection.setup().roots[grab_screen].root;
    let pointer_before = driver.pointer_position().expect("the pointer is read");
    let status = grab_connection
        .grab_pointer(
            false,
            grab_root,
            EventMask::NO_EVENT,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            0u32,
            0u32,
            x11rb::CURRENT_TIME,
        )
        .expect("the pointer grab is requested")
        .reply()
        .expect("the pointer grab status is read");
    assert_eq!(status.status, GrabStatus::SUCCESS);
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Pointer {
                x: point.0 + 20,
                y: point.1 + 20,
            }],
        )
        .expect_err("a grabbed pointer route is refused");
    assert!(protected(error).contains("pointer grab"));
    assert_eq!(
        driver.pointer_position().expect("the pointer is read"),
        pointer_before,
        "the refused event did not move the pointer"
    );
    grab_connection
        .ungrab_pointer(x11rb::CURRENT_TIME)
        .expect("the pointer grab is released")
        .check()
        .expect("the pointer grab release is checked");

    let status = grab_connection
        .grab_keyboard(
            false,
            grab_root,
            x11rb::CURRENT_TIME,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )
        .expect("the keyboard grab is requested")
        .reply()
        .expect("the keyboard grab status is read");
    assert_eq!(status.status, GrabStatus::SUCCESS);
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Key {
                keysym: keysym_of('a'),
                pressed: true,
            }],
        )
        .expect_err("a grabbed keyboard route is refused");
    assert!(protected(error).contains("keyboard grab"));
    grab_connection
        .ungrab_keyboard(x11rb::CURRENT_TIME)
        .expect("the keyboard grab is released")
        .check()
        .expect("the keyboard grab release is checked");

    // This window belongs to the test process itself. Every input path,
    // including releases owed by HeldInput, must refuse it before XTest runs.
    let own = test_window(
        &connection,
        root_window,
        pid_atom,
        20,
        20,
        Some(std::process::id()),
    );
    let own_point = (70, 70);
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Pointer {
                x: own_point.0,
                y: own_point.1,
            }],
        )
        .expect_err("Neha's own window is protected");
    assert!(protected(error).contains("Neha"));
    connection
        .set_input_focus(InputFocus::PARENT, own, x11rb::CURRENT_TIME)
        .expect("the own-window focus is asked for")
        .check()
        .expect("the own-window focus is set");
    for pressed in [true, false] {
        let error = local
            .inject(
                "bot-1",
                &[ControlEvent::Key {
                    keysym: keysym_of('a'),
                    pressed,
                }],
            )
            .expect_err("Neha's own window refuses key down and key up");
        assert!(protected(error).contains("Neha"));
    }
    // Restore focus to the external client before clicking it: otherwise the
    // click hits an unfocused xterm and triggers Openbox's synchronous
    // click-to-focus pointer grab, racing the following pointer move.
    connection
        .set_input_focus(InputFocus::PARENT, external, x11rb::CURRENT_TIME)
        .expect("the external focus is restored")
        .check()
        .expect("the external focus restore is checked");
    driver
        .pointer(Pointer::Move {
            x: u32::from(point.0),
            y: u32::from(point.1),
        })
        .expect("the test returns the pointer to the external client");
    let move_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while driver.pointer_position().expect("the pointer is read") != point {
        assert!(
            tokio::time::Instant::now() < move_deadline,
            "the pointer did not settle over the external client (at {:?}, want {point:?})",
            driver.pointer_position()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: true,
            }],
        )
        .expect("the external button press records its receiving client");
    driver
        .pointer(Pointer::Move {
            x: u32::from(own_point.0),
            y: u32::from(own_point.1),
        })
        .expect("the test places the pointer over its own window");
    let move_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while driver.pointer_position().expect("the pointer is read") != own_point {
        assert!(
            tokio::time::Instant::now() < move_deadline,
            "the pointer did not settle over Neha's own window (at {:?}, want {own_point:?})",
            driver.pointer_position()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect_err("a release into Neha's own window is also refused");
    let reason = protected(error);
    assert!(reason.contains("Neha"), "{reason}");
    driver
        .pointer(Pointer::Move {
            x: u32::from(point.0),
            y: u32::from(point.1),
        })
        .expect("the test returns the pointer to the original client");
    let move_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while driver.pointer_position().expect("the pointer is read") != point {
        assert!(
            tokio::time::Instant::now() < move_deadline,
            "the pointer did not settle back over the original client (at {:?}, want {point:?})",
            driver.pointer_position()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect("the owed release returns to the original client");
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect_err("a release without a verified press is refused");
    assert!(unsupported(error).contains("verified press"));

    // A window without ownership cannot be distinguished from Neha and fails
    // closed with the protected error class.
    let _unknown = test_window(&connection, root_window, pid_atom, 150, 20, None);
    let error = local
        .inject("bot-1", &[ControlEvent::Pointer { x: 200, y: 70 }])
        .expect_err("an unowned window is not a verified target");
    assert!(protected(error).contains("owning process"));
    let _ = std::process::Command::new("kill")
        .arg(helper_pid.trim())
        .status();

    // Local text uses only keysyms the shared keyboard map already knows: a
    // known string types without borrowing a spare keycode, and a character
    // the map cannot produce is a single unsupported event that leaves the map
    // exactly as it found it.
    connection
        .set_input_focus(InputFocus::PARENT, external, x11rb::CURRENT_TIME)
        .expect("the external focus is asked for")
        .check()
        .expect("the external focus is set");
    local
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "local text".to_owned(),
            }],
        )
        .expect("known keysyms type without a remap");
    let mapped: std::collections::HashSet<u32> = before
        .iter()
        .copied()
        .filter(|symbol| *symbol != 0)
        .collect();
    let unmapped = (0x4e00u32..=0x9fff)
        .filter_map(char::from_u32)
        .find(|character| !mapped.contains(&keysym_of(*character)))
        .expect("the map leaves a CJK character unused");
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: unmapped.to_string(),
            }],
        )
        .expect_err("an unmapped character is one unsupported event");
    assert!(unsupported(error).contains("text"));
    assert_eq!(keyboard_mapping(&display), before);

    desktops.stop("bot-1").await;
}

#[tokio::test]
async fn local_linux_text_and_keys_never_rewrite_the_keyboard_map() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = local_test_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc, window manager, and xterm");
        return;
    };
    let displays = TestDisplays::new(4);
    let desktops = Desktops::new(root.path(), settings(&displays, &programs));
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let display = format!(":{}", address.display);
    neha_computer_daemon::screen_driver::wait_for_window(&display, Duration::from_secs(20))
        .await
        .expect("the desktop's own window maps before external clients launch");
    let local = LocalScreen::new(Some(display.clone()));

    // Launch a receiver outside this test's process tree, so the Local route
    // can verify and reach it exactly as it reaches a user's own terminal.
    let received = root.path().join("local-received.txt");
    let ready = root.path().join("local-ready.txt");
    let receiver = script(
        &root.path().join("local-receiver.sh"),
        &format!(
            "#!/bin/sh\nprintf ready > '{}'\nwhile IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done\n",
            ready.display(),
            received.display()
        ),
    );
    let pid_file = root.path().join("local-xterm.pid");
    let launcher = script(
        &root.path().join("local-xterm.sh"),
        &format!(
            "#!/bin/sh\nLANG=C.UTF-8\nexport LANG\nxterm -geometry 40x10+400+300 -e '{}' >/dev/null 2>&1 &\nprintf '%s' $! > '{}'\n",
            receiver.display(),
            pid_file.display()
        ),
    );
    std::process::Command::new(&launcher)
        .env("DISPLAY", &display)
        .status()
        .expect("the external xterm launches");
    let external_pid = std::fs::read_to_string(&pid_file)
        .expect("the external xterm PID is written")
        .parse::<u32>()
        .expect("the external xterm PID is a number");
    await_ready(&ready).await;

    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, InputFocus};

    let (connection, screen) = x11rb::connect(Some(&display)).expect("the display opens");
    let root_window = connection.setup().roots[screen].root;
    let pid_atom = connection
        .intern_atom(false, b"_NET_WM_PID")
        .expect("the PID atom is interned")
        .reply()
        .expect("the PID atom is read")
        .atom;
    let (connection, window) = tokio::task::spawn_blocking(move || {
        let mut connection = connection;
        for _ in 0..400 {
            if let Some(window) =
                window_with_pid(&mut connection, root_window, pid_atom, external_pid)
            {
                return (connection, window);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("the external xterm window never appeared");
    })
    .await
    .expect("the external xterm window waiter finishes");
    connection
        .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)
        .expect("the external focus is asked for")
        .check()
        .expect("the external focus is set");
    assert!(
        local.control_available(),
        "the external terminal is a target"
    );

    let before = keyboard_mapping(&display);

    // Upper case, punctuation, space, and a newline arrive as one Local text
    // event. The first two map levels produce them without rewriting the map.
    local
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "Hello, World!\n".to_owned(),
            }],
        )
        .expect("Local text types through the existing keyboard map");
    assert_eq!(written_line(&received, 1).await, "Hello, World!");
    assert_eq!(
        keyboard_mapping(&display),
        before,
        "Local text must leave the shared keyboard map exactly as it found it"
    );

    // A character the map's first two levels cannot produce refuses the whole
    // event as unsupported and touches neither the map nor the terminal.
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "你好".to_owned(),
            }],
        )
        .expect_err("an XKB-unknown character is one unsupported event");
    assert!(unsupported(error).contains("text"));
    assert_eq!(keyboard_mapping(&display), before);
    assert_eq!(
        std::fs::read_to_string(&received).expect("the receiver output is read"),
        "Hello, World!\n"
    );

    // A level-one keysym with no Shift held uses a temporary Shift_L without
    // remapping the keyboard.
    for event in [
        ControlEvent::Key {
            keysym: 0x42,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0x42,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: false,
        },
    ] {
        local
            .inject("bot-1", &[event])
            .expect("a level-one key injects without a remap");
    }
    assert_eq!(written_line(&received, 2).await, "B");
    assert_eq!(keyboard_mapping(&display), before);

    // While the viewer holds Shift_L, a level-one keysym sends its keycode as
    // it is and leaves the viewer's Shift down: the following level-zero key
    // still types the upper-case character the held Shift produces.
    for event in [
        ControlEvent::Key {
            keysym: 0xffe1,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0x41,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0x41,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0x61,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0x61,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0xffe1,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: false,
        },
    ] {
        local
            .inject("bot-1", &[event])
            .expect("a key under the viewer's Shift stays injectable");
    }
    assert_eq!(written_line(&received, 3).await, "AA");
    assert_eq!(keyboard_mapping(&display), before);

    // Releasing Shift_L returns to level-zero typing.
    for event in [
        ControlEvent::Key {
            keysym: 0x61,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0x61,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: false,
        },
    ] {
        local
            .inject("bot-1", &[event])
            .expect("a lower-case key injects after Shift goes up");
    }
    assert_eq!(written_line(&received, 4).await, "a");
    assert_eq!(keyboard_mapping(&display), before);

    // Held Control, Alt, and Super must not turn a literal text submission
    // into shortcuts: the no-remap text path puts every held modifier up and
    // restores it when the text ends.
    for keysym in [0xffe3, 0xffe9, 0xffeb] {
        local
            .inject(
                "bot-1",
                &[ControlEvent::Key {
                    keysym,
                    pressed: true,
                }],
            )
            .expect("the held modifier goes down");
    }
    local
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "Ctrl-safe\n".to_owned(),
            }],
        )
        .expect("literal text types with modifiers held");
    for keysym in [0xffe3, 0xffe9, 0xffeb] {
        local
            .inject(
                "bot-1",
                &[ControlEvent::Key {
                    keysym,
                    pressed: false,
                }],
            )
            .expect("the held modifier goes up");
    }
    assert_eq!(written_line(&received, 5).await, "Ctrl-safe");
    assert_eq!(keyboard_mapping(&display), before);

    let _ = std::process::Command::new("kill")
        .arg(external_pid.to_string())
        .status();
    desktops.stop("bot-1").await;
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
    // The browser waits for this gate before it maps a window. A file, not a
    // sleep, makes the ordering deterministic: the test decides exactly when
    // the window can appear.
    let gate = root.path().join("browser-gate");
    let browser = root.path().join("delayed-browser.sh");
    script(
        &browser,
        &format!(
            "#!/bin/sh\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nexec xterm -bg white -fg black -e sleep 600\n",
            gate.display()
        ),
    );
    let displays = TestDisplays::new(2);
    let mut settings = settings(&displays, &programs);
    settings.browser = browser.to_string_lossy().into_owned();
    let desktops = Desktops::new(root.path(), settings);

    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let display = format!(":{}", address.display);
    let mut capture = tokio::spawn(async move {
        neha_computer_daemon::screen_driver::picture_when_ready(&display, Duration::from_secs(20))
            .await
    });
    // The window has not mapped yet, so the capture must not return: a
    // screenshot of the empty root would be a blank picture the Bot cannot use.
    let early = tokio::time::timeout(Duration::from_millis(500), &mut capture).await;
    assert!(
        early.is_err(),
        "the screenshot returned before the browser window was mapped"
    );
    // Let the browser map its window; the capture now finishes with a painted
    // frame instead of the blank root.
    std::fs::write(&gate, b"go").expect("the gate opens");
    let picture = tokio::time::timeout(Duration::from_secs(20), capture)
        .await
        .expect("the capture finishes once the window maps")
        .expect("the capture task did not panic")
        .expect("a painted browser frame appears");
    assert!(
        !neha_computer::picture::is_blank(&picture),
        "the screenshot is not the empty frame"
    );
    assert!(root.path().join("bot-1").is_dir());

    desktops.stop("bot-1").await;
    assert!(desktops.address("bot-1").is_none());
    assert!(
        tokio::net::UnixStream::connect(&address.vnc_socket)
            .await
            .is_err(),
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
    let displays = TestDisplays::new(2);
    let desktops = Desktops::new(root.path(), settings(&displays, &programs));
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
            dx: 0,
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
    let displays = TestDisplays::new(3);
    let desktops = Desktops::new(root.path(), settings(&displays, &programs));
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
    let displays = TestDisplays::new(2);
    let settings = DesktopSettings {
        server: "true".to_owned(),
        window_manager: "true".to_owned(),
        browser: "true".to_owned(),
        displays: displays.range(),
        ready_limit: Duration::from_millis(300),
        ..DesktopSettings::default()
    };
    let desktops = Desktops::new(root.path(), settings);
    let error = desktops.ensure("bot-1").await.expect_err("no X server");
    assert!(error.to_string().contains("did not start"), "{error}");
    assert!(desktops.address("bot-1").is_none());
}

/// Returns the desktop's whole keyboard mapping, level for level.
fn keyboard_mapping(display: &str) -> Vec<u32> {
    KeyboardMapReader::open(display).read()
}

/// One X connection that can read the keyboard map repeatedly.
///
/// The Chromium observer polls every few milliseconds; reconnecting for each
/// sample would add X traffic and startup work of its own.
struct KeyboardMapReader {
    connection: x11rb::rust_connection::RustConnection,
    min_keycode: u8,
    keycode_count: u8,
}

impl KeyboardMapReader {
    fn open(display: &str) -> Self {
        use x11rb::connection::Connection as _;

        let (connection, _) = x11rb::connect(Some(display)).expect("the display opens");
        let setup = connection.setup();
        Self {
            min_keycode: setup.min_keycode,
            keycode_count: setup.max_keycode - setup.min_keycode + 1,
            connection,
        }
    }

    fn read(&self) -> Vec<u32> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let mapping = self
            .connection
            .get_keyboard_mapping(self.min_keycode, self.keycode_count)
            .expect("the keyboard map is asked for")
            .reply()
            .expect("the keyboard map is read");
        mapping.keysyms
    }
}

/// Returns how many keycodes in a display's current map produce no keysym.
fn spare_keycode_count(display: &str, mapping: &[u32]) -> usize {
    use x11rb::connection::Connection as _;

    let (connection, _) = x11rb::connect(Some(display)).expect("the display opens");
    let setup = connection.setup();
    let keycodes = usize::from(setup.max_keycode - setup.min_keycode + 1);
    let stride = mapping.len() / keycodes;
    mapping
        .chunks_exact(stride)
        .filter(|symbols| symbols.iter().all(|symbol| *symbol == 0))
        .count()
}

/// Returns the window a desktop's client shows, when the window tree has one.
///
/// The desktop starts the client as its browser; the test needs the client
/// itself, so the window is found through the window manager's tree rather than
/// assumed to be a child of the root.
fn client_window(connection: &x11rb::rust_connection::RustConnection, root: u32) -> Option<u32> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let mut queue = vec![root];
    for _ in 0..4 {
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
                let class = connection
                    .get_property(false, child, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok());
                if let Some(class) = class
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

/// Finds a mapped client window by its EWMH process id.
fn window_with_pid(
    connection: &mut x11rb::rust_connection::RustConnection,
    root: u32,
    pid_atom: u32,
    pid: u32,
) -> Option<u32> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, MapState};

    let mut queue = vec![root];
    for _ in 0..4 {
        let mut next = Vec::new();
        for window in queue {
            let tree = connection.query_tree(window).ok()?.reply().ok()?;
            for child in tree.children {
                if let Some(attributes) = connection
                    .get_window_attributes(child)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    && attributes.map_state == MapState::VIEWABLE
                    && let Some(reply) = connection
                        .get_property(false, child, pid_atom, AtomEnum::CARDINAL, 0, 1)
                        .ok()
                        .and_then(|cookie| cookie.reply().ok())
                    && reply.value32().and_then(|mut values| values.next()) == Some(pid)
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

/// Creates a small override-redirect window, optionally claiming a process id.
fn test_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: u32,
    pid_atom: u32,
    x: i16,
    y: i16,
    pid: Option<u32>,
) -> u32 {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        AtomEnum, ConnectionExt as _, CreateWindowAux, MapState, PropMode, WindowClass,
    };

    let window = connection.generate_id().expect("a window id is allocated");
    let auxiliary = CreateWindowAux::default()
        .override_redirect(1u32)
        .background_pixel(0xffff_ffffu32);
    connection
        .create_window(
            0,
            window,
            root,
            x,
            y,
            100,
            100,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &auxiliary,
        )
        .expect("the test window is created")
        .check()
        .expect("the test window creation is checked");
    if let Some(pid) = pid {
        connection
            .change_property(
                PropMode::REPLACE,
                window,
                pid_atom,
                AtomEnum::CARDINAL,
                32,
                1,
                &pid.to_ne_bytes(),
            )
            .expect("the test window PID is written")
            .check()
            .expect("the test window PID is checked");
    }
    connection
        .map_window(window)
        .expect("the test window is mapped")
        .check()
        .expect("the test window mapping is checked");
    let attributes = connection
        .get_window_attributes(window)
        .expect("the test window attributes are asked for")
        .reply()
        .expect("the test window attributes are read");
    assert_eq!(attributes.map_state, MapState::VIEWABLE);
    window
}

/// Focuses the desktop's client, so the keys the driver sends reach its shell.
///
/// The desktop answers as soon as its RFB socket is up, so the client may still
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

/// Waits for a client to write `count` newline-terminated lines and returns the last one.
async fn written_line(path: &Path, count: usize) -> String {
    for _ in 0..400 {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.bytes().filter(|&byte| byte == b'\n').count() >= count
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
async fn viewer_and_hosted_input_reach_the_desktop_and_keep_its_keyboard_map() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let displays = TestDisplays::new(4);
    let Some(desktop) = typing_desktop(root.path(), displays.range()).await else {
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
        .inject(ControlEvent::Wheel { delta: -1, dx: 0 })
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

    // Upper case, punctuation, and characters this keyboard map has no keysym
    // for: the driver borrows spare keycodes for the whole line.
    let text = "Hello, 世界!";
    assert_eq!(
        desktop.driver.type_text(text).expect("the text types"),
        text.chars().count()
    );
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 2).await, text);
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
    assert_eq!(written_line(&desktop.received, 3).await, text);
    assert_eq!(keyboard_mapping(&desktop.display), before);

    // A mapped-only line first: the terminal client is live and has caught up
    // with its input before the composed text that makes the Hosted driver
    // publish keyboard-map generations.
    desktop
        .desktops
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "ready\n".to_owned(),
            }],
        )
        .expect("the warm-up line reaches the desktop");
    assert_eq!(written_line(&desktop.received, 4).await, "ready");
    let before = keyboard_mapping(&desktop.display);
    let spares = spare_keycode_count(&desktop.display, &before);
    let mapped: std::collections::HashSet<u32> = before
        .iter()
        .copied()
        .filter(|symbol| *symbol != 0)
        .collect();

    // Chinese, an emoji, punctuation, and enough distinct characters the map
    // cannot produce to name more keysyms than one batch of spares can cover,
    // so the driver must type in several remap batches.
    let mut text = String::from("你好世界，测试123 🙂");
    let mut unmapped: std::collections::HashSet<u32> = text
        .chars()
        .map(keysym_of)
        .filter(|keysym| !mapped.contains(keysym))
        .collect();
    let mut next = 0x4e00u32;
    while unmapped.len() <= spares {
        let character = char::from_u32(next).expect("a CJK scalar");
        next += 1;
        if text.contains(character) || mapped.contains(&keysym_of(character)) {
            continue;
        }
        if !unmapped.insert(keysym_of(character)) {
            continue;
        }
        text.push(character);
    }
    // The trailing newline rides inside the same text event and submits the
    // line to the terminal's reader.
    desktop
        .desktops
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: format!("{text}\n"),
            }],
        )
        .expect("the viewer's text reaches the desktop");
    assert_eq!(written_line(&desktop.received, 5).await, text);
    assert_eq!(
        keyboard_mapping(&desktop.display),
        before,
        "typing must leave the keyboard map exactly as it found it"
    );

    // Upper case, punctuation, and Chinese travel as one text submission too:
    // the Hosted driver remaps what the map cannot produce and restores it.
    let mixed = "Hello, World! 你好";
    desktop
        .desktops
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: format!("{mixed}\n"),
            }],
        )
        .expect("mixed text reaches the desktop");
    assert_eq!(written_line(&desktop.received, 6).await, mixed);
    assert_eq!(
        keyboard_mapping(&desktop.display),
        before,
        "Hosted text leaves the keyboard map exactly as it found it"
    );

    // A test window observes the X buttons each wheel axis becomes, so the
    // horizontal mapping is verified through the real X server.
    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask};

    let (connection, screen) = x11rb::connect(Some(&desktop.display)).expect("the display opens");
    let root_window = connection.setup().roots[screen].root;
    let observer = test_window(&connection, root_window, 0, 0, 0, None);
    connection
        .change_window_attributes(
            observer,
            &ChangeWindowAttributesAux::default()
                .event_mask(EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE),
        )
        .expect("the observer button masks are selected")
        .check()
        .expect("the observer button masks are checked");
    desktop
        .driver
        .pointer(Pointer::Move { x: 50, y: 50 })
        .expect("the pointer moves over the observer");

    let read_buttons = |observed: &mut Vec<(u8, bool)>| {
        while let Some(event) = connection
            .poll_for_event()
            .expect("the observer event queue is read")
        {
            match event {
                Event::ButtonPress(press) => observed.push((press.detail, true)),
                Event::ButtonRelease(release) => observed.push((release.detail, false)),
                _ => {}
            }
        }
    };
    for (event, expected) in [
        (
            ControlEvent::Wheel { delta: 0, dx: 2 },
            vec![(7, true), (7, false), (7, true), (7, false)],
        ),
        (
            ControlEvent::Wheel { delta: 0, dx: -1 },
            vec![(6, true), (6, false)],
        ),
        (
            ControlEvent::Wheel { delta: 1, dx: 0 },
            vec![(5, true), (5, false)],
        ),
        (
            ControlEvent::Wheel { delta: -1, dx: 1 },
            vec![(4, true), (4, false), (7, true), (7, false)],
        ),
    ] {
        desktop
            .driver
            .inject(event)
            .expect("the wheel event is injected");
        let mut observed = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            read_buttons(&mut observed);
            if observed.len() >= expected.len() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the wheel buttons did not arrive: {observed:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(observed, expected);
    }

    desktop.desktops.stop("bot-1").await;
}

#[tokio::test]
async fn hosted_text_puts_up_held_modifiers_and_restores_them() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let displays = TestDisplays::new(4);
    let Some(desktop) = typing_desktop(root.path(), displays.range()).await else {
        eprintln!("skipped: this machine has no Xvnc, window manager, or xterm");
        return;
    };

    // A viewer holds Shift while a text submission arrives. Typing the text
    // under Shift would turn it into upper case and break passwords/CJK, so
    // the held modifier goes up for the text and back afterwards.
    desktop
        .driver
        .key_sym(0xffe1, true)
        .expect("Shift goes down");
    desktop
        .desktops
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "abc".to_owned(),
            }],
        )
        .expect("the text types");
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 1).await, "abc");

    // Shift was restored: the next letter is still shifted.
    desktop.driver.key_sym(0x61, true).expect("a goes down");
    desktop.driver.key_sym(0x61, false).expect("a goes up");
    desktop
        .driver
        .key_sym(0xffe1, false)
        .expect("Shift goes up");
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 2).await, "A");

    // A held Control must not turn the text into a shortcut either.
    desktop
        .driver
        .key_sym(0xffe3, true)
        .expect("Control goes down");
    desktop
        .desktops
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "xa".to_owned(),
            }],
        )
        .expect("the text types with Control held");
    desktop
        .driver
        .key_sym(0xffe3, false)
        .expect("Control goes up");
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 3).await, "xa");

    desktop.desktops.stop("bot-1").await;
}

#[tokio::test]
async fn cancelled_input_is_a_no_op_and_later_input_works() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let displays = TestDisplays::new(4);
    let Some(desktop) = typing_desktop(root.path(), displays.range()).await else {
        eprintln!("skipped: this machine has no Xvnc, window manager, or xterm");
        return;
    };

    // Hold Shift so a text path that released modifiers before checking
    // cancellation would leave it up.
    desktop
        .driver
        .key_sym(0xffe1, true)
        .expect("Shift goes down");
    let pointer_before = desktop
        .driver
        .pointer_position()
        .expect("the pointer is read");

    // Cancelled before verification: no key, click, wheel, or modifier change
    // reaches the X server.
    let cancel = InjectCancel::new();
    cancel.cancel();
    for event in [
        ControlEvent::Key {
            keysym: 0x61,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0x61,
            pressed: false,
        },
        ControlEvent::Text {
            text: "abc".to_owned(),
        },
        ControlEvent::Pointer { x: 300, y: 200 },
        ControlEvent::Button {
            button: 1,
            pressed: true,
        },
        ControlEvent::Button {
            button: 1,
            pressed: false,
        },
        ControlEvent::Wheel { delta: -3, dx: 2 },
        ControlEvent::Text {
            text: "你好".to_owned(),
        },
    ] {
        desktop
            .driver
            .inject_cancellable_for_test(event, &cancel)
            .expect("a cancelled event is a no-op");
    }
    assert_eq!(
        desktop
            .driver
            .pointer_position()
            .expect("the pointer is read"),
        pointer_before,
        "a cancelled pointer, click, or wheel moved nothing"
    );

    // The token is cancelled by the route verification itself: the backend
    // must recheck before sending any discrete event or releasing modifiers.
    let pointer_cancel = InjectCancel::new();
    desktop
        .driver
        .inject_cancelled_after_verification_for_test(
            ControlEvent::Pointer { x: 300, y: 200 },
            &pointer_cancel,
        )
        .expect("a cancelled pointer is a no-op");
    assert_eq!(
        desktop
            .driver
            .pointer_position()
            .expect("the pointer is read"),
        pointer_before,
        "the pointer did not move after verification was cancelled"
    );
    let click_cancel = InjectCancel::new();
    desktop
        .driver
        .inject_cancelled_after_verification_for_test(
            ControlEvent::Button {
                button: 1,
                pressed: true,
            },
            &click_cancel,
        )
        .expect("a cancelled click is a no-op");
    let wheel_cancel = InjectCancel::new();
    desktop
        .driver
        .inject_cancelled_after_verification_for_test(
            ControlEvent::Wheel { delta: -3, dx: 2 },
            &wheel_cancel,
        )
        .expect("a cancelled wheel is a no-op");
    let text_cancel = InjectCancel::new();
    desktop
        .driver
        .inject_cancelled_after_verification_for_test(
            ControlEvent::Text {
                text: "abc".to_owned(),
            },
            &text_cancel,
        )
        .expect("a cancelled text is a no-op");

    // The backend must report `Cancelled` for a press it never sent, so the
    // worker does not synthesize an impossible release for a button with no
    // verified target.
    let cancel = InjectCancel::new();
    cancel.cancel();
    assert_eq!(
        desktop
            .driver
            .inject_cancellable_for_test(
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
                &cancel,
            )
            .expect("a cancelled press is a no-op"),
        InjectOutcome::Cancelled
    );

    // Shift is still down and the cancelled events typed nothing: the next
    // un-cancelled letter is shifted, and only it reaches the receiver.
    desktop.driver.key_sym(0x61, true).expect("a goes down");
    desktop.driver.key_sym(0x61, false).expect("a goes up");
    desktop
        .driver
        .key_sym(0xffe1, false)
        .expect("Shift goes up");
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 1).await, "A");
    assert_eq!(
        std::fs::read_to_string(&desktop.received)
            .expect("the receiver output is read")
            .lines()
            .count(),
        1,
        "the cancelled events typed nothing into the terminal"
    );

    // The same desktop keeps accepting input afterwards.
    desktop.driver.key_sym(0x61, true).expect("a goes down");
    desktop.driver.key_sym(0x61, false).expect("a goes up");
    desktop.driver.key_chord("Enter").expect("Enter presses");
    assert_eq!(written_line(&desktop.received, 2).await, "a");

    desktop.desktops.stop("bot-1").await;
}

/// Returns the Chromium binary the desktop test may run, when this machine
/// has one. A system install is preferred; `NEHA_TEST_CHROMIUM` names the
/// Playwright or bundled binary on a machine that ships no system browser.
fn chromium_binary() -> Option<String> {
    if let Ok(path) = std::env::var("NEHA_TEST_CHROMIUM") {
        let path = path.trim();
        if !path.is_empty() && Path::new(path).is_file() {
            return Some(path.to_owned());
        }
    }
    [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
    ]
    .into_iter()
    .find(|program| present(program))
    .map(str::to_owned)
}

/// Returns the mapped window whose `_NET_WM_NAME` is `title`.
///
/// The page title names the window on every Chromium build: Chromium and
/// Google Chrome disagree about `WM_CLASS` ("Chromium" against
/// "Google-chrome"), and the gate's Ubuntu image ships Google Chrome. The
/// window manager's frame around the client has no title of its own, so the
/// title match lands on the client window itself.
fn titled_window(
    connection: &x11rb::rust_connection::RustConnection,
    root: u32,
    title: &str,
) -> Option<u32> {
    use x11rb::protocol::xproto::{ConnectionExt as _, MapState};

    let mut queue = vec![root];
    for _ in 0..4 {
        let mut next = Vec::new();
        for window in queue {
            let tree = connection.query_tree(window).ok()?.reply().ok()?;
            for child in tree.children {
                let mapped = connection
                    .get_window_attributes(child)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE);
                if mapped && window_title(connection, child).as_deref() == Some(title) {
                    return Some(child);
                }
                next.push(child);
            }
        }
        queue = next;
    }
    None
}

/// Reads the window title Chromium publishes as `_NET_WM_NAME`.
fn window_title(
    connection: &x11rb::rust_connection::RustConnection,
    window: u32,
) -> Option<String> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let atom = connection
        .intern_atom(false, b"_NET_WM_NAME")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let property = connection
        .get_property(false, window, atom, AtomEnum::ANY, 0, 4096)
        .ok()?
        .reply()
        .ok()?;
    String::from_utf8(property.value).ok()
}

/// Lists the windows on a display as `id class=... title=... mapped=...`, so a
/// timeout reports what the test saw instead of only what it expected.
fn window_inventory(connection: &x11rb::rust_connection::RustConnection, root: u32) -> String {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, MapState};

    let mut seen = Vec::new();
    let mut queue = vec![root];
    for _ in 0..4 {
        let mut next = Vec::new();
        for window in queue {
            let Ok(tree) = connection
                .query_tree(window)
                .map_err(|_| ())
                .and_then(|cookie| cookie.reply().map_err(|_| ()))
            else {
                continue;
            };
            for child in tree.children {
                let class = connection
                    .get_property(false, child, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .map(|property| String::from_utf8_lossy(&property.value).into_owned())
                    .unwrap_or_default();
                let title = window_title(connection, child).unwrap_or_default();
                let mapped = connection
                    .get_window_attributes(child)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE);
                seen.push(format!(
                    "{child:#x} class={class:?} title={title:?} mapped={mapped}"
                ));
                next.push(child);
            }
        }
        queue = next;
    }
    if seen.is_empty() {
        "none".to_owned()
    } else {
        seen.join("; ")
    }
}

// A real Chromium page receives composed text and the horizontal wheel through
// the isolated X server, not only a terminal: the page writes its input value
// into its window title, which the test reads over X11.
#[tokio::test]
async fn chromium_receives_composed_text_and_horizontal_wheel_on_xvnc() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(chromium) = chromium_binary() else {
        eprintln!("skipped: this machine has no Chromium for the desktop gate");
        return;
    };
    if !present("Xvnc") || !present("openbox") || !present("ibus-daemon") {
        eprintln!("skipped: this machine has no Xvnc, window manager, or IBus");
        return;
    }
    let page = root.path().join("chromium-input.html");
    std::fs::write(
        &page,
        "<!doctype html><meta charset=\"utf-8\"><title>Neha Chromium Input</title>\
         <body style=\"margin:0;background:#fff\">\
         <input id=\"i\" autofocus style=\"display:block;width:700px;height:50px;margin:20px;font-size:24px\" oninput=\"scheduleTitle()\">\
         <input id=\"j\" style=\"display:block;width:300px;height:40px;margin:20px;font-size:20px\" onfocus=\"document.title='focus-j'\">\
         <input id=\"k\" style=\"display:block;width:300px;height:40px;margin:20px;font-size:20px\" onfocus=\"document.title='focus-k'\">\
         <div id=\"s\" style=\"position:absolute;left:20px;top:100px;width:300px;height:200px;overflow:auto\" onscroll=\"document.title='scroll:'+this.scrollLeft+','+this.scrollTop\">\
         <div style=\"width:2000px;height:2000px\"></div></div>\
         <script>\
         let titleTimer;\
         let keySeen = false;\
         function scheduleTitle() {\
           if (keySeen) return;\
           clearTimeout(titleTimer);\
           titleTimer = setTimeout(\
             () => {\
               document.title = document.getElementById('i').value || 'Neha Chromium Input';\
             }, 100);\
         }\
         addEventListener('keydown', (event) => {\
           if (event.key === 'Enter' || event.key === 'Tab') {\
             keySeen = true;\
             clearTimeout(titleTimer);\
             document.title = 'key:' + event.key;\
           }\
         });\
         addEventListener('load', () => {\
           requestAnimationFrame(() => requestAnimationFrame(() => {\
             document.getElementById('i').focus();\
             document.title = 'Neha Chromium Ready';\
           }));\
         });\
         </script></body>",
    )
    .expect("the Chromium test page is written");
    let profile = root.path().join("chromium-profile");
    let browser = script(
        &root.path().join("chromium-browser.sh"),
        &format!(
            "#!/bin/sh\nexec '{chromium}' --no-sandbox --disable-gpu --disable-dev-shm-usage --disable-extensions --disable-background-networking --disable-sync --no-first-run --no-default-browser-check --user-data-dir='{}' --window-size=800,600 --app='file://{}'\n",
            profile.display(),
            page.display()
        ),
    );
    let displays = TestDisplays::new(4);
    let desktops = Desktops::new(
        root.path(),
        DesktopSettings {
            server: "Xvnc".to_owned(),
            window_manager: "openbox".to_owned(),
            browser: browser.to_string_lossy().into_owned(),
            displays: displays.range(),
            geometry: "800x600".to_owned(),
            frame_rate: 5,
            ..DesktopSettings::default()
        },
    );
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    assert!(
        desktops.input_method_ready("bot-1"),
        "the Chromium desktop registered its private IBus engine"
    );
    let display = format!(":{}", address.display);
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;

    let (connection, screen) = x11rb::connect(Some(&display)).expect("the display opens");
    let root_window = connection.setup().roots[screen].root;
    let mut window = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(75);
    while tokio::time::Instant::now() < deadline {
        if let Some(found) = titled_window(&connection, root_window, "Neha Chromium Ready") {
            window = Some(found);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let window = window.unwrap_or_else(|| {
        panic!(
            "the Chromium page maps as a window titled \"Neha Chromium Ready\" \
             (browser {chromium}); windows on {display}: {}",
            window_inventory(&connection, root_window)
        )
    });
    connection
        .set_input_focus(
            x11rb::protocol::xproto::InputFocus::PARENT,
            window,
            x11rb::CURRENT_TIME,
        )
        .expect("the Chromium window is focused")
        .check()
        .expect("the Chromium focus is checked");
    connection.flush().expect("the Chromium focus is flushed");

    // Prove the page is loaded and its input is receiving keys before the
    // composed text: type a mapped character, wait until the page shows it in
    // the title, and clear it again. A page still starting up would otherwise
    // trail the driver's keyboard-map generations.
    desktops
        .inject(
            "bot-1",
            &[ControlEvent::Text {
                text: "w".to_owned(),
            }],
        )
        .expect("the readiness key reaches the desktop");
    let mut title = String::new();
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == "w" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        title, "w",
        "the Chromium page receives a mapped key before composed text"
    );
    for pressed in [true, false] {
        desktops
            .inject(
                "bot-1",
                &[ControlEvent::Key {
                    keysym: 0xff08,
                    pressed,
                }],
            )
            .expect("the readiness key is cleared");
    }
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == "Neha Chromium Input" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        title, "Neha Chromium Input",
        "the readiness key is cleared before composed text"
    );
    // The ASCII probe above travels over XTest, not IBus; wait until GTK's
    // asynchronous IBus FocusIn reaches the private engine so composed text
    // does not race and silently fall back to XTest keycode borrowing.
    let focus_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !desktops.input_method_focused_for_test("bot-1") {
        assert!(
            tokio::time::Instant::now() < focus_deadline,
            "the private IBus engine did not observe Chromium focus"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let driver = ScreenDriver::open(&display).expect("the display opens for the lock key");
    driver.key_sym(0xff7f, true).expect("Num_Lock presses");
    driver.key_sym(0xff7f, false).expect("Num_Lock releases");
    let before = keyboard_mapping(&display);
    let map_changed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_polling = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let poller = {
        let before = before.clone();
        let reader = KeyboardMapReader::open(&display);
        let map_changed = std::sync::Arc::clone(&map_changed);
        let stop_polling = std::sync::Arc::clone(&stop_polling);
        std::thread::spawn(move || {
            while !stop_polling.load(std::sync::atomic::Ordering::Relaxed) {
                if reader.read() != before {
                    map_changed.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };

    // Long enough to cross a text batch boundary and exercise the engine's
    // normal multi-character commit path; the observer below proves no
    // keycode is borrowed.
    let mut text = String::from("你好世界，测试123 🙂 Hello, World!");
    let mut seen: std::collections::HashSet<char> = text.chars().collect();
    let mut next = 0x4e00u32;
    while text.chars().count() < 128 {
        let character = char::from_u32(next).expect("a CJK scalar");
        next += 1;
        if seen.insert(character) {
            text.push(character);
        }
    }
    let cancel = InjectCancel::new();
    assert_eq!(
        desktops
            .inject_cancellable_for_test(
                "bot-1",
                &ControlEvent::Text { text: text.clone() },
                &cancel,
            )
            .expect("the composed text reaches the desktop"),
        InjectOutcome::Applied
    );
    for _ in 0..800 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == text {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(title, text, "Chromium keeps every composed character");

    // The Bot's own Type action uses the same private engine. Its single
    // composed character appends through the spawn-blocking path.
    let typed = format!("{text}汉");
    let output = desktops
        .perform(
            "bot-1",
            &ScreenCommand::Type {
                text: "汉".to_owned(),
            },
        )
        .await
        .expect("the Type action reaches the desktop");
    assert!(
        matches!(output, ScreenOutput::Text(ref result) if result == "typed 1"),
        "the Type action reports one typed character"
    );
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == typed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(title, typed, "the Type action appends through the engine");

    // Pure mapped text with Shift characters and a Tab/Return stays on the
    // no-remap path; the observer below proves no spare keycode was borrowed.
    assert_eq!(
        desktops
            .inject_cancellable_for_test(
                "bot-1",
                &ControlEvent::Text {
                    text: "Hello, A!@#\t".to_owned(),
                },
                &InjectCancel::new(),
            )
            .expect("pure mapped text with a Tab reaches the desktop"),
        InjectOutcome::Applied
    );
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == "focus-j" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        title, "focus-j",
        "pure mapped Tab moves focus as a key event"
    );
    assert_eq!(
        desktops
            .inject_cancellable_for_test(
                "bot-1",
                &ControlEvent::Text {
                    text: "Z!\n".to_owned(),
                },
                &InjectCancel::new(),
            )
            .expect("pure mapped text with Return reaches the desktop"),
        InjectOutcome::Applied
    );
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == "key:Enter" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(title, "key:Enter", "pure mapped Return stays a key event");
    stop_polling.store(true, std::sync::atomic::Ordering::Relaxed);
    poller.join().expect("the keyboard-map observer finishes");
    assert!(
        !map_changed.load(std::sync::atomic::Ordering::Relaxed),
        "the composed text never borrows a keycode or changes the keyboard map"
    );
    // Cancellation before the first character sends nothing.
    let title_before_cancel = title.clone();
    let cancelled = InjectCancel::new();
    cancelled.cancel();
    assert_eq!(
        desktops
            .inject_cancellable_for_test(
                "bot-1",
                &ControlEvent::Text {
                    text: "不应出现".to_owned(),
                },
                &cancelled,
            )
            .expect("a cancelled text is a no-op"),
        InjectOutcome::Cancelled
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    title = window_title(&connection, window).unwrap_or_default();
    assert_eq!(
        title, title_before_cancel,
        "a cancelled text did not change the input"
    );
    assert_eq!(
        keyboard_mapping(&display),
        before,
        "composed text leaves the keyboard map as it found it"
    );

    // A mixed text carrying a control keeps the XTest transport so Return
    // and Tab keep their key meaning in Chromium. Focus is on j after the
    // pure-mapped Tab above; its Tab moves to k, then Enter stays a key event.
    let controls = InjectCancel::new();
    assert_eq!(
        desktops
            .inject_cancellable_for_test(
                "bot-1",
                &ControlEvent::Text {
                    text: "你好\t".to_owned(),
                },
                &controls,
            )
            .expect("the mixed tab text reaches the desktop"),
        InjectOutcome::Applied
    );
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == "focus-k" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        title, "focus-k",
        "a mixed text sends tab as a Tab key event that moves focus"
    );
    assert_eq!(
        desktops
            .inject_cancellable_for_test(
                "bot-1",
                &ControlEvent::Text {
                    text: "你好\n".to_owned(),
                },
                &InjectCancel::new(),
            )
            .expect("the mixed newline text reaches the desktop"),
        InjectOutcome::Applied
    );
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if title == "key:Enter" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        title, "key:Enter",
        "a mixed text sends newline as a Return key event"
    );
    driver.key_sym(0xff7f, true).expect("Num_Lock presses");
    driver.key_sym(0xff7f, false).expect("Num_Lock releases");

    // The horizontal wheel turns into a horizontal scroll in the page.
    let over = connection
        .translate_coordinates(window, root_window, 100, 220)
        .expect("the scroll point is translated")
        .reply()
        .expect("the scroll point is read");
    desktops
        .inject(
            "bot-1",
            &[ControlEvent::Pointer {
                x: u16::try_from(over.dst_x).expect("the scroll point is on the display"),
                y: u16::try_from(over.dst_y).expect("the scroll point is on the display"),
            }],
        )
        .expect("the pointer moves over the scroll area");
    desktops
        .inject("bot-1", &[ControlEvent::Wheel { delta: 0, dx: 2 }])
        .expect("the horizontal wheel turns");
    let mut scrolled = false;
    for _ in 0..400 {
        title = window_title(&connection, window).unwrap_or_default();
        if let Some(position) = title.strip_prefix("scroll:")
            && let Some((left, _)) = position.split_once(',')
            && left.parse::<u32>().is_ok_and(|left| left > 0)
        {
            scrolled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        scrolled,
        "Chromium scrolls sideways from the horizontal wheel: {title:?}"
    );

    // With the Hosted engine and browser still running, a client that never
    // registered with IBus (no IM environment) keeps the fallback when it owns
    // X focus. The engine's stale FocusIn must not route its text to IBus.
    if present("xterm") {
        let received = root.path().join("focus-received.txt");
        let ready = root.path().join("focus-ready.txt");
        let receiver = script(
            &root.path().join("focus-receiver.sh"),
            &format!(
                "#!/bin/sh\nprintf ready > '{}'\nwhile IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done\n",
                ready.display(),
                received.display()
            ),
        );
        let mut xterm = std::process::Command::new("xterm")
            .args([
                "-T",
                "Neha Input Fallback",
                "-e",
                receiver.to_str().expect("the receiver path is UTF-8"),
            ])
            .env_clear()
            .env("DISPLAY", &display)
            .env("HOME", root.path())
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the unregistered terminal starts");
        for _ in 0..400 {
            if ready.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(ready.exists(), "the unregistered terminal is ready");
        use x11rb::protocol::xproto::MapState;
        let mut xterm_window = None;
        for _ in 0..400 {
            let candidate = client_window(&connection, root_window);
            let viewable = candidate
                .and_then(|candidate| {
                    connection
                        .get_window_attributes(candidate)
                        .ok()
                        .and_then(|cookie| cookie.reply().ok())
                        .map(|attributes| (candidate, attributes.map_state))
                })
                .filter(|(_, map_state)| *map_state == MapState::VIEWABLE)
                .map(|(candidate, _)| candidate);
            if viewable.is_some() {
                xterm_window = viewable;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let xterm_window = xterm_window.unwrap_or_else(|| {
            panic!(
                "the unregistered terminal maps a client window; windows on {display}: {}",
                window_inventory(&connection, root_window)
            )
        });
        let mut focused = false;
        for _ in 0..400 {
            if connection
                .set_input_focus(
                    x11rb::protocol::xproto::InputFocus::PARENT,
                    xterm_window,
                    x11rb::CURRENT_TIME,
                )
                .expect("the terminal focus is asked for")
                .check()
                .is_ok()
            {
                focused = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(focused, "the terminal focus is checked");
        connection.flush().expect("the terminal focus is flushed");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            desktops
                .inject_cancellable_for_test(
                    "bot-1",
                    &ControlEvent::Text {
                        text: "你好".to_owned(),
                    },
                    &InjectCancel::new(),
                )
                .expect("the terminal receives text while IBus is running"),
            InjectOutcome::Applied
        );
        for pressed in [true, false] {
            desktops
                .inject(
                    "bot-1",
                    &[ControlEvent::Key {
                        keysym: 0xff0d,
                        pressed,
                    }],
                )
                .expect("Enter reaches the terminal");
        }
        let line = written_line(&received, 1).await;
        let _ = xterm.kill();
        let _ = xterm.wait();
        assert_eq!(
            line, "你好",
            "a non-IBus client with X focus keeps the XTest fallback"
        );
    } else {
        eprintln!("skipped: this machine has no xterm for the focus-routing check");
    }
    desktops.stop("bot-1").await;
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
            ibus: None,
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

/// A detached X client used by the Local control test to prove that a held
/// button's motion and release reach the original receiver.
#[test]
#[ignore]
fn x11_button_receiver_helper() {
    use std::io::Write as _;

    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
        GrabMode, GrabStatus, PropMode, WindowClass,
    };

    let display = std::env::var("DISPLAY").expect("the helper display is set");
    let ready = std::env::var("NEHA_TEST_BUTTON_READY").expect("the helper ready path is set");
    let events = std::env::var("NEHA_TEST_BUTTON_EVENTS").expect("the helper event path is set");
    let (connection, screen) = x11rb::connect(Some(&display)).expect("the helper display opens");
    let root = connection.setup().roots[screen].root;
    let window = connection
        .generate_id()
        .expect("the helper window id is allocated");
    let auxiliary = CreateWindowAux::default()
        .override_redirect(1u32)
        .background_pixel(0xffff_ffffu32);
    connection
        .create_window(
            0,
            window,
            root,
            40,
            40,
            200,
            120,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &auxiliary,
        )
        .expect("the helper window is created")
        .check()
        .expect("the helper window creation is checked");
    let pid_atom = connection
        .intern_atom(false, b"_NET_WM_PID")
        .expect("the helper PID atom is interned")
        .reply()
        .expect("the helper PID atom is read")
        .atom;
    connection
        .change_property(
            PropMode::REPLACE,
            window,
            pid_atom,
            AtomEnum::CARDINAL,
            32,
            1,
            &std::process::id().to_ne_bytes(),
        )
        .expect("the helper PID is written")
        .check()
        .expect("the helper PID is checked");
    let attributes = ChangeWindowAttributesAux::default()
        .event_mask(EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE);
    connection
        .change_window_attributes(window, &attributes)
        .expect("the helper button mask is selected")
        .check()
        .expect("the helper button mask is checked");
    connection
        .map_window(window)
        .expect("the helper window is mapped")
        .check()
        .expect("the helper window mapping is checked");
    connection.flush().expect("the helper window is flushed");
    std::fs::write(&ready, std::process::id().to_string())
        .expect("the helper ready file is written");
    let mut output = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&events)
        .expect("the helper event file is opened");

    while let Ok(event) = connection.wait_for_event() {
        match event {
            Event::ButtonPress(_) => {
                // Complete the grab before signaling the test so a subsequent
                // pointer move or window destroy never races grab installation.
                let status = connection
                    .grab_pointer(
                        false,
                        window,
                        EventMask::BUTTON_RELEASE,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                        0u32,
                        0u32,
                        x11rb::CURRENT_TIME,
                    )
                    .expect("the helper grab is requested")
                    .reply()
                    .expect("the helper grab status is read");
                assert_eq!(status.status, GrabStatus::SUCCESS);
                writeln!(output, "press").expect("the helper press is written");
                output.flush().expect("the helper press is flushed");
            }
            Event::ButtonRelease(_) => {
                // Confirm the X server processed UngrabPointer before
                // signaling the test so its next grab probe never sees a
                // stale grab.
                connection
                    .ungrab_pointer(x11rb::CURRENT_TIME)
                    .expect("the helper grab is released")
                    .check()
                    .expect("the helper grab release is checked");
                writeln!(output, "release").expect("the helper release is written");
                output.flush().expect("the helper release is flushed");
            }
            _ => {}
        }
    }
}

/// Waits until a killed child process (including every thread in its thread
/// group) is waitable by `Child::try_wait`, without reaping it.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
async fn wait_child_waitable(pid: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is a valid zeroed out-parameter; `WNOWAIT | WNOHANG`
        // checks exit readiness without blocking or reaping the child.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
            )
        };
        if result == 0 {
            // SAFETY: `waitid` succeeded and populated `info` when a child is
            // waitable; `si_pid()` is 0 when `WNOHANG` saw no waitable child.
            if unsafe { info.si_pid() } != 0 {
                return;
            }
        } else if std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
            // If a wrapper launched Chromium as a grandchild instead of
            // exec'ing it, wait until /proc shows it gone or a single-thread
            // zombie.
            let exited = match std::fs::read_to_string(format!("/proc/{pid}/status")) {
                Ok(status) => {
                    let zombie = status
                        .lines()
                        .find_map(|line| line.strip_prefix("State:\t"))
                        .is_some_and(|state| state.starts_with('Z') || state.starts_with('X'));
                    let threads = status
                        .lines()
                        .find_map(|line| line.strip_prefix("Threads:\t"))
                        .and_then(|count| count.trim().parse::<u32>().ok());
                    zombie && threads == Some(1)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(_) => false,
            };
            if exited {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "killed browser {pid} never became waitable"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The Hosted browser talks CDP over an inherited anonymous pipe (fd 3/4),
/// never a loopback TCP port, and serves semantic snapshots and actions
/// against the same visible Chromium.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_hosted_browser_uses_a_devtools_pipe_and_answers_browser_tools() {
    if !present("Xvnc") || !present("openbox") {
        eprintln!("skipped: this machine has no Xvnc or openbox");
        return;
    }
    let Some(chromium) = chromium_binary() else {
        eprintln!("skipped: this machine has no Chromium binary");
        return;
    };
    let root = tempfile::tempdir().expect("a temporary workspace");
    let displays = TestDisplays::new(2);
    let settings = DesktopSettings {
        server: "Xvnc".to_owned(),
        window_manager: "openbox".to_owned(),
        browser: chromium,
        ibus: None,
        geometry: "800x600".to_owned(),
        frame_rate: 5,
        displays: displays.range(),
        ..DesktopSettings::default()
    };
    let desktops = Desktops::new(root.path(), settings);
    let bot_folder = root.path().join("bot-1");
    std::fs::create_dir_all(&bot_folder).expect("the Bot folder");
    std::fs::write(bot_folder.join("upload.txt"), b"hello").expect("an upload file");

    // A small local page the browser opens over plain HTTP (only loopback).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a local test HTTP listener");
    let http_port = listener.local_addr().expect("the test HTTP address").port();
    let page = "<!doctype html><html><head><title>Neha Browser Test</title></head><body>\
        <h1>Sign in</h1>\
        <form id=\"form\" onsubmit=\"event.preventDefault(); document.getElementById('status').textContent = 'submitted:' + document.getElementById('email').value; document.title = 'submitted:' + document.getElementById('email').value;\">\
        <label for=\"email\">Email</label><input id=\"email\" name=\"email\" type=\"email\" placeholder=\"you@example.com\">\
        <label for=\"password\">Password</label><input id=\"password\" name=\"password\" type=\"password\">\
        <label for=\"country\">Country</label><select id=\"country\" name=\"country\"><option value=\"us\">United States</option><option value=\"ca\">Canada</option></select>\
        <label for=\"keylog\">Keylog</label><input id=\"keylog\" name=\"keylog\" type=\"text\">\
        <button id=\"go\" type=\"submit\">Sign in</button>\
        <div id=\"host\"></div>\
        <input id=\"upload\" type=\"file\" aria-label=\"Hidden upload\" style=\"display:none\" onchange=\"document.title = 'file:' + this.files[0].name\">\
        </form>\
        <iframe src=\"/frame\" title=\"Frame\"></iframe>\
        <p id=\"status\">idle</p>\
        <script>\
        const root = document.getElementById('host').attachShadow({mode:'open'});\
        root.innerHTML = '<button id=\"shadow\">Shadow Action</button>';\
        root.getElementById('shadow').addEventListener('click', () => { document.title = 'Shadow clicked'; });\
        </script>\
        </body></html>";
    let frame = "<!doctype html><html><head><title>Frame</title></head><body><button>Frame button</button></body></html>";
    let page = page.as_bytes().to_vec();
    let frame = frame.as_bytes().to_vec();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let page = page.clone();
            let frame = frame.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buf = [0u8; 2048];
                let read = stream.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = if path == "/frame" { &frame } else { &page };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.write_all(body).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let address = desktops
        .ensure("bot-1")
        .await
        .expect("the Hosted desktop starts");
    let browser = |command: ScreenCommand| {
        let desktops = &desktops;
        async move {
            // Under heavy parallel test load Chromium's cold start or repair
            // can miss the product's 8s pipe-readiness budget several times.
            // Retry only that timeout up to the Chromium startup budget so
            // this evidence test measures the browser path rather than
            // scheduler starvation; every other error fails now.
            for attempt in 0..8 {
                match ScreenBackend::perform(desktops, "bot-1", &command).await {
                    Ok(ScreenOutput::Text(text)) => return text,
                    Ok(other) => panic!("unexpected browser output: {other:?}"),
                    Err(error) if attempt < 7 && error.contains("did not answer (timed out)") => {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    Err(error) => panic!("browser command failed ({command:?}): {error}"),
                }
            }
            unreachable!("the retry loop returns or panics")
        }
    };

    // The browser process carries the pipe flag and anonymous fd 3/4, never
    // a loopback CDP listener argument.
    let profile = format!("--user-data-dir={}", bot_folder.join(".browser").display());
    let find_browser = |profile: &str| -> Option<(u32, String)> {
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let command = String::from_utf8_lossy(&raw).replace('\0', " ");
            if command.contains("--remote-debugging-pipe") && command.contains(profile) {
                return Some((pid, command));
            }
        }
        None
    };
    let (browser_pid, browser_command) = find_browser(&profile).unwrap_or_else(|| {
        panic!("no Chromium process with --remote-debugging-pipe for {profile} was found")
    });
    assert!(
        browser_command.contains("--remote-debugging-pipe"),
        "{browser_command}"
    );
    assert!(
        !browser_command.contains("--remote-debugging-port")
            && !browser_command.contains("--remote-debugging-address"),
        "the browser must not open a CDP TCP listener: {browser_command}"
    );
    let command_pipe = std::fs::read_link(format!("/proc/{browser_pid}/fd/3"))
        .expect("Chromium must inherit the command pipe on fd 3");
    let response_pipe = std::fs::read_link(format!("/proc/{browser_pid}/fd/4"))
        .expect("Chromium must inherit the response pipe on fd 4");
    for (fd, link) in [(3, &command_pipe), (4, &response_pipe)] {
        assert!(
            link.to_string_lossy().starts_with("pipe:["),
            "Chromium's DevTools fd {fd} must be an anonymous pipe, got {link:?}"
        );
    }
    assert_ne!(
        command_pipe, response_pipe,
        "commands and responses must use separate anonymous pipes"
    );
    // The old loopback port derivation must not be listened on.
    let legacy_port = 9220 + address.display;
    let legacy_hex = format!("{legacy_port:04X}");
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(contents) = std::fs::read_to_string(table) else {
            continue;
        };
        for line in contents.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 || fields[3] != "0A" {
                continue;
            }
            if let Some((_, local_port)) = fields[1].split_once(':') {
                assert_ne!(
                    local_port, legacy_hex,
                    "no CDP TCP listener may exist on the old port {legacy_port} ({table})"
                );
            }
        }
    }

    let url = format!("http://127.0.0.1:{http_port}/");
    let navigated = browser(ScreenCommand::BrowserNavigate { url: url.clone() }).await;
    assert!(navigated.contains("URL: http://127.0.0.1:"), "{navigated}");
    assert!(navigated.contains("Neha Browser Test"), "{navigated}");
    assert!(navigated.contains("Status: loaded"), "{navigated}");

    let snapshot = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(snapshot.contains("Neha Browser Test"), "{snapshot}");
    assert!(snapshot.contains("Sign in"), "{snapshot}");
    assert!(snapshot.contains("Iframes: 1"), "{snapshot}");
    assert!(
        !snapshot.contains("Frame button"),
        "iframe content is not part of the main snapshot: {snapshot}"
    );
    assert!(
        snapshot.contains("file_input \"Hidden upload\" [hidden]"),
        "a hidden file input keeps its role and ref: {snapshot}"
    );
    let reference = |text: &str, needle: &str| {
        text.lines()
            .find(|line| line.contains(needle))
            .and_then(|line| line.split_whitespace().next())
            .filter(|reference| reference.starts_with('@'))
            .unwrap_or_else(|| panic!("no control matching {needle:?}: {text}"))
            .to_owned()
    };
    let shadow_ref = reference(&snapshot, "button \"Shadow Action\"");

    // Shadow DOM: the snapshot traverses the open shadow root and a trusted
    // click reaches the button inside it.
    let clicked = browser(ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::Click {
            target: shadow_ref.clone(),
        },
    })
    .await;
    assert!(clicked.contains("clicked"), "{clicked}");
    let after_shadow = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(
        after_shadow.contains("Title: Shadow clicked"),
        "the shadow button's click ran: {after_shadow}"
    );
    let keylog_ref = reference(&after_shadow, "textbox \"Keylog\"");

    // Shift+A and Shift+1 insert an uppercase A and shifted punctuation.
    let focused = browser(ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::Type {
            target: Some(keylog_ref.clone()),
            text: String::new(),
        },
    })
    .await;
    assert!(focused.contains("typed into"), "{focused}");
    for key in ["Shift+A", "Shift+1"] {
        let pressed = browser(ScreenCommand::BrowserAct {
            action: neha::computer::BrowserAction::Press {
                key: key.to_owned(),
            },
        })
        .await;
        assert!(pressed.contains("pressed"), "{pressed}");
    }
    let after_keys = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(
        after_keys.contains("value=\"A!\""),
        "Shift+A and Shift+1 inserted A and !: {after_keys}"
    );
    let country_ref = reference(&after_keys, "combobox \"Country\"");
    let email_ref = reference(&after_keys, "textbox \"Email\"");

    // Select returns the readable option label.
    let selected = browser(ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::Select {
            target: country_ref.clone(),
            value: "ca".to_owned(),
        },
    })
    .await;
    assert_eq!(selected, format!("selected \"Canada\" on {country_ref}"));

    // Enter submits the form on the focused email input.
    let filled = browser(ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::Fill {
            target: email_ref.clone(),
            text: "ada@example.com".to_owned(),
        },
    })
    .await;
    assert!(filled.contains("filled"), "{filled}");
    let pressed = browser(ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::Press {
            key: "Enter".to_owned(),
        },
    })
    .await;
    assert!(pressed.contains("pressed"), "{pressed}");
    let submitted = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(
        submitted.contains("Title: submitted:ada@example.com"),
        "Enter submitted the form: {submitted}"
    );
    assert!(
        submitted.contains("value=\"ca: Canada\""),
        "the selected option shows in the next snapshot: {submitted}"
    );
    let upload_ref = reference(&submitted, "file_input \"Hidden upload\"");

    // A hidden file input accepts a real upload through DOM.setFileInputFiles.
    let uploaded = browser(ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::Upload {
            target: upload_ref.clone(),
            path: "upload.txt".to_owned(),
        },
    })
    .await;
    assert!(uploaded.contains("uploaded \"upload.txt\""), "{uploaded}");
    let after_upload = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(
        after_upload.contains("Title: file:upload.txt"),
        "the file input's change handler saw the upload: {after_upload}"
    );
    let password_ref = reference(&after_upload, "textbox \"Password\"");

    // A Vault secret fill on an HTTP page is refused and never echoes the value.
    let refused = ScreenBackend::perform(
        &desktops,
        "bot-1",
        &ScreenCommand::BrowserAct {
            action: neha::computer::BrowserAction::FillSecret {
                target: password_ref,
                text: "do-not-echo-me".into(),
                allow_http: false,
                expected_origin: None,
            },
        },
    )
    .await
    .expect_err("plain HTTP refuses a secret fill");
    assert!(refused.contains("HTTPS"), "{refused}");
    assert!(!refused.contains("do-not-echo-me"), "{refused}");

    // Cold start: stopping the desktop drops its browser and pipe; the next
    // browser command starts a new desktop with a new pipe and page target.
    desktops.stop("bot-1").await;
    let restarted = browser(ScreenCommand::BrowserNavigate { url: url.clone() }).await;
    assert!(restarted.contains("Status: loaded"), "{restarted}");
    let cold_snapshot = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(
        cold_snapshot.contains("Neha Browser Test"),
        "the cold-started browser serves the page: {cold_snapshot}"
    );

    // Crash and repair: killing the browser process while its desktop stays
    // up makes the next browser command repair the browser on the same
    // display, with a new pipe that still answers semantic tools.
    let (cold_pid, _) = find_browser(&profile).expect("the cold-started browser process");
    assert_ne!(
        cold_pid, browser_pid,
        "the cold start replaced the original browser process"
    );
    let killed = std::process::Command::new("kill")
        .args(["-9", &cold_pid.to_string()])
        .status()
        .expect("kill runs");
    assert!(killed.success(), "the browser process was killed");
    // The desktop owns the Child handle, so the killed multithreaded browser
    // becomes waitable only once every thread in its thread group exits. Poll
    // `waitid(WNOWAIT | WNOHANG)` so `try_wait` in `repair_programs` is
    // guaranteed to reap it without leaving the child reaped early.
    wait_child_waitable(cold_pid).await;
    let repaired = browser(ScreenCommand::BrowserNavigate { url: url.clone() }).await;
    assert!(
        repaired.contains("Status: loaded"),
        "the repaired browser navigates: {repaired}"
    );
    let (repaired_pid, _) = find_browser(&profile).expect("the repaired browser process");
    assert_ne!(
        repaired_pid, cold_pid,
        "repair started a new browser process"
    );
    let repaired_pipe = std::fs::read_link(format!("/proc/{repaired_pid}/fd/3"))
        .expect("the repaired command pipe");
    assert!(
        repaired_pipe.to_string_lossy().starts_with("pipe:["),
        "the repaired browser inherits an anonymous pipe, got {repaired_pipe:?}"
    );
    let repaired_snapshot = browser(ScreenCommand::BrowserSnapshot { query: None }).await;
    assert!(
        repaired_snapshot.contains("Neha Browser Test"),
        "the repaired browser serves the page: {repaired_snapshot}"
    );

    desktops.stop("bot-1").await;
    server.abort();
}
