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

#[tokio::test]
async fn local_control_verifies_the_receiving_x11_application() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ChangeWindowAttributesAux, ConnectionExt as _, EventMask, GrabMode, GrabStatus, InputFocus,
    };

    let root = tempfile::tempdir().expect("a temporary workspace");
    let Some(programs) = desktop_programs(root.path()) else {
        eprintln!("skipped: this machine has no Xvnc and window manager");
        return;
    };
    if !present("xterm") {
        eprintln!("skipped: this machine has no xterm");
        return;
    }
    let desktops = Desktops::new(
        root.path(),
        DesktopSettings {
            displays: 180..=189,
            ..settings(180, &programs)
        },
    );
    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let display = format!(":{}", address.display);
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
        ControlEvent::Wheel { delta: -1 },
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
    assert_eq!(written_line(&button_events, 3).await, "press");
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
    assert!(error.starts_with("unsupported:"), "{error}");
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
    assert!(error.starts_with("unsupported:"), "{error}");
    assert!(error.contains("keysym"), "{error}");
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
    assert!(error.starts_with("unsupported:"), "{error}");
    assert!(error.contains("keysym"), "{error}");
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
        assert!(error.starts_with("unsupported:"), "{error}");
        assert!(error.contains("button"), "{error}");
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
    assert!(error.contains("pointer grab"), "{error}");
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
    assert!(error.contains("keyboard grab"), "{error}");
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
    assert!(error.contains("Neha"), "{error}");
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
        assert!(error.contains("Neha"), "{error}");
    }
    driver
        .pointer(Pointer::Move {
            x: u32::from(point.0),
            y: u32::from(point.1),
        })
        .expect("the test returns the pointer to the external client");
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
    let error = local
        .inject(
            "bot-1",
            &[ControlEvent::Button {
                button: 1,
                pressed: false,
            }],
        )
        .expect_err("a release into Neha's own window is also refused");
    assert!(error.contains("Neha"), "{error}");
    driver
        .pointer(Pointer::Move {
            x: u32::from(point.0),
            y: u32::from(point.1),
        })
        .expect("the test returns the pointer to the original client");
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
    assert!(error.starts_with("unsupported:"), "{error}");

    // A window without ownership cannot be distinguished from Neha and fails
    // closed with the unsupported error class.
    let _unknown = test_window(&connection, root_window, pid_atom, 150, 20, None);
    let error = local
        .inject("bot-1", &[ControlEvent::Pointer { x: 200, y: 70 }])
        .expect_err("an unowned window is not a verified target");
    assert!(error.starts_with("unsupported:"), "{error}");
    let _ = std::process::Command::new("kill")
        .arg(helper_pid.trim())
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
    let mut settings = settings(92, &programs);
    settings.browser = browser.to_string_lossy().into_owned();
    let desktops = Desktops::new(root.path(), settings);

    let address = desktops.ensure("bot-1").await.expect("the desktop starts");
    let display = format!(":{}", address.display);
    let mut capture = tokio::spawn(async move {
        neha_computer::screen_driver::picture_when_ready(&display, Duration::from_secs(20)).await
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
    assert!(!picture.is_blank(), "the screenshot is not the empty frame");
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
                writeln!(output, "press").expect("the helper press is written");
                output.flush().expect("the helper press is flushed");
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
            }
            Event::ButtonRelease(_) => {
                writeln!(output, "release").expect("the helper release is written");
                output.flush().expect("the helper release is flushed");
                connection
                    .ungrab_pointer(x11rb::CURRENT_TIME)
                    .expect("the helper grab is released")
                    .check()
                    .expect("the helper grab release is checked");
            }
            _ => {}
        }
    }
}
