//! The desktop a Hosted Computer keeps for each Bot.
//!
//! A Bot's screen is a headless X server with a VNC server inside it, a window
//! manager, and one browser. The VNC server serves pixels only: it accepts no
//! keyboard, pointer, or clipboard input, so nothing that reaches it can move
//! the desktop. Everything that does move it goes through the Computer's own
//! actions, which is what lets one place decide who controls a screen.
//!
//! A desktop outlives one run: its browser profile is in the Bot's directory
//! inside the Workspace, so a sign-in survives the run, the desktop's stop, and
//! the container's restart.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use tokio::process::{Child, Command};

/// How long a desktop gets to answer on its VNC port by default.
const READY_LIMIT: Duration = Duration::from_secs(20);
/// How often the wait for a starting desktop looks at its VNC port.
const READY_INTERVAL: Duration = Duration::from_millis(100);
/// How long a browser gets to prove it stays up.
const BROWSER_SETTLE: Duration = Duration::from_millis(400);
/// The only environment a desktop's programs see.
const DESKTOP_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// The displays one Computer hands out by default.
const DISPLAYS: std::ops::RangeInclusive<u16> = 10..=99;
/// The VNC port offset from a display number, as X does it.
const VNC_PORT_BASE: u16 = 5900;

/// The programs and size a desktop starts with.
#[derive(Clone, Debug)]
pub struct DesktopSettings {
    /// The X server that carries a VNC server, such as `Xvnc`.
    pub server: String,
    /// The window manager.
    pub window_manager: String,
    /// The browser a Bot's screen starts with.
    pub browser: String,
    /// The screen size, as the X server spells it.
    pub geometry: String,
    /// The most frames a second the VNC server sends to each viewer.
    pub frame_rate: u32,
    /// The X display numbers this Computer may hand out.
    pub displays: std::ops::RangeInclusive<u16>,
    /// How long a desktop gets to answer on its VNC port.
    pub ready_limit: Duration,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            server: "Xvnc".to_owned(),
            window_manager: "openbox".to_owned(),
            browser: "chromium".to_owned(),
            geometry: "1280x800".to_owned(),
            frame_rate: 25,
            displays: DISPLAYS,
            ready_limit: READY_LIMIT,
        }
    }
}

impl DesktopSettings {
    /// Reads the settings a deployment may override from its environment.
    #[must_use]
    pub fn from_environment() -> Self {
        let default = Self::default();
        let value = |name: &str, fallback: String| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .unwrap_or(fallback)
        };
        Self {
            server: value("NEHA_SCREEN_SERVER", default.server),
            window_manager: value("NEHA_SCREEN_WINDOW_MANAGER", default.window_manager),
            browser: value("NEHA_SCREEN_BROWSER", default.browser),
            geometry: value("NEHA_SCREEN_GEOMETRY", default.geometry),
            frame_rate: std::env::var("NEHA_SCREEN_FRAME_RATE")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(default.frame_rate),
            displays: default.displays,
            ready_limit: default.ready_limit,
        }
    }
}

/// Where a desktop's frame stream is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenAddress {
    /// The X display number the desktop runs on.
    pub display: u16,
    /// The loopback address of its VNC server.
    pub vnc: SocketAddr,
}

impl ScreenAddress {
    /// Returns the address for a display number on this machine's loopback.
    #[must_use]
    pub fn of(display: u16) -> Self {
        Self {
            display,
            vnc: SocketAddr::from((Ipv4Addr::LOCALHOST, VNC_PORT_BASE + display)),
        }
    }
}

/// Why a desktop could not be served.
#[derive(Debug, thiserror::Error)]
pub enum ScreenError {
    /// This machine cannot run the programs a desktop needs.
    #[error("this Computer cannot start a desktop: {0}")]
    Unavailable(String),
    /// The desktop did not answer in time.
    #[error("the screen did not start: {0}")]
    Starting(String),
    /// A Bot name that is not one path component.
    #[error("the Bot {0:?} cannot have a screen")]
    Bot(String),
}

/// Decides whether a starting desktop's VNC port answers for it.
type ReadyProbe = std::sync::Arc<dyn Fn(u32, SocketAddr) -> bool + Send + Sync>;

/// One Bot's desktop.
struct Desktop {
    address: ScreenAddress,
    /// The X server, the window manager, and the browser, in start order.
    ///
    /// The roles are named so a program that quit can be replaced on its own:
    /// a desktop is still a desktop while its X server answers.
    server: Child,
    manager: Child,
    browser: Child,
    /// The X server's process id, so every later watch can ask whether the
    /// endpoint it is about to use is still this desktop's.
    x_pid: u32,
}

/// Every desktop this Computer is running.
pub struct Desktops {
    root: PathBuf,
    settings: DesktopSettings,
    inner: Mutex<HashMap<String, Desktop>>,
    /// Serializes starts: one Computer brings up one desktop at a time, so two
    /// viewers of the same Bot cannot each start one.
    starting: tokio::sync::Mutex<()>,
    /// Set once the channel that owns these desktops is over: nothing may be
    /// started afterwards.
    closed: std::sync::atomic::AtomicBool,
    /// Whether a port answers as the desktop's own server.
    ready: ReadyProbe,
}

impl Desktops {
    /// Makes a manager for the Workspace root and its settings.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, settings: DesktopSettings) -> Self {
        Self {
            root: root.into(),
            settings,
            inner: Mutex::new(HashMap::new()),
            starting: tokio::sync::Mutex::new(()),
            closed: std::sync::atomic::AtomicBool::new(false),
            ready: std::sync::Arc::new(owns_listener),
        }
    }

    /// Makes a manager whose desktops are ready when a probe says so.
    ///
    /// A unit test needs no X server: it checks the desktop's lifecycle, while
    /// the real readiness rule runs against the real Xvnc in the integration
    /// tests.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    #[must_use]
    pub fn new_with_ready(
        root: impl Into<PathBuf>,
        settings: DesktopSettings,
        ready: ReadyProbe,
    ) -> Self {
        let mut manager = Self::new(root, settings);
        manager.ready = ready;
        manager
    }

    /// Returns the desktop's address, starting the desktop when it is not up.
    ///
    /// The first caller starts it and waits until its VNC server answers; a
    /// second caller for the same Bot waits for the same start. A manager that
    /// was shut down starts nothing: the channel that owned it is over.
    pub async fn ensure(&self, bot: &str) -> Result<ScreenAddress, ScreenError> {
        use std::sync::atomic::Ordering;

        if !one_component(bot) {
            return Err(ScreenError::Bot(bot.to_owned()));
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }
        // Two viewers of one Bot wait for the same start instead of racing to
        // start two desktops for it.
        let _one_start = self.starting.lock().await;
        // A desktop whose X server is gone serves nobody: its display may now
        // belong to another process, so it is replaced instead of cached.
        let stale = {
            let inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            inner
                .get(bot)
                .map(|desktop| desktop.address)
                .filter(|address| {
                    let pid = inner.get(bot).map(|desktop| desktop.x_pid);
                    pid.is_none_or(|pid| !(self.ready)(pid, address.vnc))
                })
        };
        if let Some(stale) = stale {
            self.stop(bot).await;
            let _ = stale;
        } else if let Some(address) = self.address(bot) {
            // A desktop keeps its display while its X server answers. The
            // window manager or the browser may have quit under it (OOM, a
            // Bot's `pkill`, a crash): replace the program here instead of
            // serving a screen that will never show a window.
            let repaired = {
                let mut inner = self
                    .inner
                    .lock()
                    .expect("the desktop table is not poisoned");
                match inner.get_mut(bot) {
                    Some(desktop) => self.repair(bot, desktop),
                    None => Ok(()),
                }
            };
            match repaired {
                Ok(()) => return Ok(address),
                // A program this Computer cannot start again leaves the
                // desktop unusable: the whole group is replaced below.
                Err(_) => self.stop(bot).await,
            }
        }
        let display = self.free_display().await?;
        let folder = self.root.join(bot);
        tokio::fs::create_dir_all(&folder)
            .await
            .map_err(|error| ScreenError::Starting(format!("{}: {error}", folder.display())))?;
        let address = ScreenAddress::of(display);
        let (server, manager, browser, x_pid) = match self.spawn(bot, &folder, address).await {
            Ok(started) => started,
            Err(error) => {
                clean_display(display);
                return Err(error);
            }
        };
        // A shutdown may have run while the desktop was starting: its display
        // must not enter the table after the drain, or it would outlive the
        // channel that owns it.
        if self.closed.load(Ordering::SeqCst) {
            end(vec![server, manager, browser]).await;
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }
        let mut inner = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned");
        inner.insert(
            bot.to_owned(),
            Desktop {
                address,
                server,
                manager,
                browser,
                x_pid,
            },
        );
        Ok(address)
    }

    /// Replaces a desktop's window manager or browser that quit.
    ///
    /// `try_wait` also reaps a child that has exited, so a crashed browser
    /// leaves no `<defunct>` behind. The X server is not replaced here: the
    /// caller only repairs a desktop whose server still answers.
    fn repair(&self, bot: &str, desktop: &mut Desktop) -> Result<(), ScreenError> {
        let display = format!(":{}", desktop.address.display);
        // A reaped child's id is gone; the process group id is still the
        // leader's, so capture it before `try_wait` reaps the leader.
        let manager_pid = desktop.manager.id();
        let manager_exited = desktop.manager.try_wait().map_err(|error| {
            ScreenError::Starting(format!("the window manager could not be watched: {error}"))
        })?;
        if manager_exited.is_some() {
            kill_group(manager_pid);
            desktop.manager = start(
                manager_command(&self.settings, &display, desktop.address.display),
                "the window manager",
            )?;
        }
        let browser_pid = desktop.browser.id();
        let browser_exited = desktop.browser.try_wait().map_err(|error| {
            ScreenError::Starting(format!("the browser could not be watched: {error}"))
        })?;
        if browser_exited.is_some() {
            // `try_wait` reaped the browser itself; its renderers and helpers
            // are still in its process group, which the group id still names.
            kill_group(browser_pid);
            let folder = self.root.join(bot);
            let mut browser = start(
                browser_command(&self.settings, &display, &folder),
                "the browser",
            )?;
            // A browser that quits at once is not a repair: let the caller
            // replace the whole desktop instead of serving an empty screen.
            let replacement = browser.id();
            match browser.try_wait() {
                Ok(Some(status)) => {
                    kill_group(replacement);
                    return Err(ScreenError::Starting(format!(
                        "the browser exited at once ({status})"
                    )));
                }
                Ok(None) => {}
                Err(error) => {
                    kill_group(replacement);
                    return Err(ScreenError::Starting(format!(
                        "the browser could not be watched: {error}"
                    )));
                }
            }
            desktop.browser = browser;
        }
        Ok(())
    }

    /// Returns the first display whose number is free and whose port is quiet.
    ///
    /// A port that already answers belongs to a desktop this manager does not
    /// hold: a display left by an earlier channel. Serving it would show
    /// another Bot's screen, so that display is skipped.
    async fn free_display(&self) -> Result<u16, ScreenError> {
        let taken = {
            let inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            inner
                .values()
                .map(|desktop| desktop.address.display)
                .collect::<Vec<u16>>()
        };
        for display in self.settings.displays.clone() {
            if taken.contains(&display) {
                continue;
            }
            if tokio::net::TcpStream::connect(ScreenAddress::of(display).vnc)
                .await
                .is_ok()
            {
                continue;
            }
            return Ok(display);
        }
        Err(ScreenError::Unavailable(
            "every display is in use".to_owned(),
        ))
    }

    /// Returns a connection to a desktop's picture stream.
    ///
    /// The stream is opened here, not by the caller: the manager checks that
    /// the endpoint belongs to the X server it started *while its own
    /// connection to it is open*, so a later reconnect cannot land on another
    /// process that took the port in between.
    pub async fn attach(
        &self,
        bot: &str,
    ) -> Result<(ScreenAddress, tokio::net::TcpStream), ScreenError> {
        let address = self.ensure(bot).await?;
        let stream = tokio::net::TcpStream::connect(address.vnc)
            .await
            .map_err(|error| {
                ScreenError::Starting(format!("the screen did not answer: {error}"))
            })?;
        // The connection is established; this asks who accepted it. It fails
        // closed: a desktop that left the table between the start and the
        // connection serves no picture, and a peer this Computer cannot account
        // for is refused rather than handed to the viewer.
        let owner = {
            let inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            inner.get(bot).map(|desktop| desktop.x_pid)
        };
        let peer = stream
            .peer_addr()
            .map_err(|error| ScreenError::Starting(format!("the screen is unusable: {error}")))?;
        let verified = owner.is_some_and(|pid| (self.ready)(pid, peer));
        if !verified {
            return Err(ScreenError::Starting(
                "the screen is no longer this Computer's".to_owned(),
            ));
        }
        stream
            .set_nodelay(true)
            .map_err(|error| ScreenError::Starting(format!("the screen is unusable: {error}")))?;
        Ok((address, stream))
    }

    /// Returns the display a Bot's desktop is on, starting it when it is not
    /// up.
    ///
    /// A Bot's first screen action starts its desktop: the Bot is working on
    /// its Computer's screen, so the screen has to be there.
    pub async fn display(&self, bot: &str) -> Result<u16, ScreenError> {
        self.ensure(bot).await.map(|address| address.display)
    }

    /// Returns a running desktop's address without starting one.
    #[must_use]
    pub fn address(&self, bot: &str) -> Option<ScreenAddress> {
        self.inner
            .lock()
            .expect("the desktop table is not poisoned")
            .get(bot)
            .map(|desktop| desktop.address)
    }

    /// Returns the X server's and the browser's process ids, for a test.
    #[cfg(test)]
    fn pids(&self, bot: &str) -> Option<(u32, u32)> {
        self.inner
            .lock()
            .expect("the desktop table is not poisoned")
            .get(bot)
            .map(|desktop| {
                (
                    desktop.server.id().unwrap_or_default(),
                    desktop.browser.id().unwrap_or_default(),
                )
            })
    }

    /// Stops a Bot's desktop and everything it started.
    pub async fn stop(&self, bot: &str) {
        let desktop = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned")
            .remove(bot);
        if let Some(desktop) = desktop {
            let display = desktop.address.display;
            end(vec![desktop.server, desktop.manager, desktop.browser]).await;
            clean_display(display);
        }
    }

    /// Refuses to start another desktop, without stopping the running ones.
    ///
    /// A channel calls this first, then joins the starts it had in flight, so
    /// no desktop can enter the table after the drain.
    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Stops every desktop and refuses to start another.
    ///
    /// A channel calls this when it ends: the desktops it started go with it,
    /// and a start still in flight stops instead of entering the table.
    pub async fn shutdown(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        let desktops: Vec<Desktop> = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned")
            .drain()
            .map(|(_, desktop)| desktop)
            .collect();
        for desktop in desktops {
            let display = desktop.address.display;
            end(vec![desktop.server, desktop.manager, desktop.browser]).await;
            clean_display(display);
        }
    }

    /// Starts the programs of one desktop, in their own process groups so a
    /// window that forks does not outlive the desktop.
    ///
    /// A program that cannot start, or one that quits at once, rolls back the
    /// whole group: a desktop is either a screen or it owns nothing.
    async fn spawn(
        &self,
        bot: &str,
        folder: &Path,
        address: ScreenAddress,
    ) -> Result<(Child, Child, Child, u32), ScreenError> {
        let display = format!(":{}", address.display);
        let mut server = Command::new(&self.settings.server);
        server
            .env_clear()
            .env("PATH", DESKTOP_PATH)
            .arg(&display)
            .args(["-geometry", &self.settings.geometry])
            .args(["-depth", "24"])
            .args(["-rfbport", &address.vnc.port().to_string()])
            .args(["-SecurityTypes", "None"])
            .arg("-localhost")
            .arg("-AlwaysShared")
            // The desktop serves pictures only. A client cannot type or point
            // through it, which is what keeps control in one place.
            .args(["-AcceptKeyEvents=0", "-AcceptPointerEvents=0"])
            .args(["-AcceptCutText=0", "-SendCutText=0"])
            // A viewer may not change the picture every other viewer sees.
            .arg("-AcceptSetDesktopSize=0")
            .args(["-FrameRate", &self.settings.frame_rate.to_string()])
            .arg("-noreset")
            .args(["-desktop", bot])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut guard = StartGuard::new();
        let mut x_server = start(server, "the X server")?;
        guard.watch(&x_server);
        let x_pid = x_server.id().unwrap_or_default();
        // A desktop's clients wait for their X server: a window manager that
        // starts before it retries, and a browser may simply quit. Readiness
        // is the X server this Computer started binding its own port.
        if let Err(error) = wait_ready(
            address.vnc,
            self.settings.ready_limit,
            &mut x_server,
            &self.ready,
        )
        .await
        {
            end(vec![x_server]).await;
            return Err(error);
        }
        let manager = match start(
            manager_command(&self.settings, &display, address.display),
            "the window manager",
        ) {
            Ok(child) => {
                guard.watch(&child);
                // Do not let the browser map before the manager owns the
                // display: such a window can stay unmapped forever.
                let _ = crate::screen_driver::wait_for_window_manager(
                    &display,
                    Duration::from_millis(500),
                )
                .await;
                child
            }
            Err(error) => {
                end(vec![x_server]).await;
                return Err(error);
            }
        };

        let browser = browser_command(&self.settings, &display, folder);
        let mut browser = match start(browser, "the browser") {
            Ok(child) => {
                guard.watch(&child);
                child
            }
            Err(error) => {
                end(vec![x_server, manager]).await;
                return Err(error);
            }
        };
        // A browser that starts and quits leaves a desktop with nothing on it;
        // say so instead of serving an empty screen.
        tokio::time::sleep(BROWSER_SETTLE).await;
        match browser.try_wait() {
            Ok(Some(status)) => {
                end(vec![x_server, manager, browser]).await;
                Err(ScreenError::Starting(format!(
                    "the browser exited at once ({status})"
                )))
            }
            Ok(None) => {
                guard.disarm();
                Ok((x_server, manager, browser, x_pid))
            }
            Err(error) => {
                end(vec![x_server, manager, browser]).await;
                Err(ScreenError::Starting(format!(
                    "the browser could not be watched: {error}"
                )))
            }
        }
    }
}

/// Owns the process groups one start has spawned so far.
///
/// A start future may be dropped while it waits for its X server (a channel
/// that ends during a cold start). Dropping this guard kills every group the
/// start had already begun, so an abandoned start owns nothing.
struct StartGuard {
    pids: Vec<u32>,
    armed: bool,
}

impl StartGuard {
    fn new() -> Self {
        Self {
            pids: Vec::new(),
            armed: true,
        }
    }

    /// Remembers a started child's process group.
    fn watch(&mut self, child: &Child) {
        if let Some(pid) = child.id() {
            self.pids.push(pid);
        }
    }

    /// Keeps the groups: the desktop now owns them.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for pid in &self.pids {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(*pid as i32), libc::SIGKILL);
            }
        }
    }
}

/// Starts one program in its own process group.
/// Builds the window manager of one desktop.
///
/// Openbox keeps its session and configuration under `HOME`. A worker's real
/// home is read-only or absent, and a manager that cannot initialize does not
/// map the browser window, so each desktop gets a scratch home of its own.
fn manager_command(settings: &DesktopSettings, display: &str, number: u16) -> Command {
    let manager_home = std::env::temp_dir().join(format!("neha-window-manager-{number}"));
    let _ = std::fs::create_dir_all(&manager_home);
    let mut manager = Command::new(&settings.window_manager);
    manager
        .env_clear()
        // Replace a manager left by an abandoned start and rescan any window
        // that was already created.
        .arg("--replace")
        .env("PATH", DESKTOP_PATH)
        .env("DISPLAY", display)
        .env("HOME", manager_home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    manager
}

/// Builds the browser of one desktop.
///
/// The browser works in the Bot's folder: its profile sits beside the Bot's
/// files, so a desktop keeps its cookies and cache for as long as the folder
/// lives. The container is the fence: Chromium's own sandbox cannot start
/// inside it, and its shared memory is small by default.
fn browser_command(settings: &DesktopSettings, display: &str, folder: &Path) -> Command {
    let profile = folder.join(".browser");
    // A worker restart reuses the Bot's profile, but Chromium leaves a
    // SingletonLock naming the old container. A stale lock makes the new
    // browser answer with an "already in use" dialog instead of a page.
    for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
        let _ = std::fs::remove_file(profile.join(name));
    }
    let mut browser = Command::new(&settings.browser);
    browser
        .env_clear()
        .env("PATH", DESKTOP_PATH)
        .env("DISPLAY", display)
        .env("HOME", folder)
        // Debian's chromium wrapper reorders unknown flags and their separate
        // values, so the profile must be one argument.
        .arg(format!("--user-data-dir={}", profile.display()))
        .args([
            "--no-sandbox",
            "--disable-dev-shm-usage",
            // Xvnc has no reliable GPU path; software painting keeps its
            // framebuffer populated instead of intermittently black.
            "--disable-gpu",
            "--enable-unsafe-swiftshader",
        ])
        .args([
            "--test-type",
            "--no-first-run",
            "--no-default-browser-check",
        ])
        .arg("--start-maximized")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    browser
}

fn start(mut process: Command, what: &str) -> Result<Child, ScreenError> {
    let program = process
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    #[cfg(unix)]
    process.process_group(0);
    // A program can be unreadable for execution for a moment: a thread that
    // forked while a script was open for writing leaves that descriptor in its
    // child until the child execs, and the kernel answers `ETXTBSY` until then.
    // A few retries outlast that window, and a program that starts first pays
    // nothing for them.
    let mut wait = Duration::from_millis(1);
    for attempt in 0..6 {
        match process.spawn() {
            Ok(child) => return Ok(child),
            Err(error) => {
                #[cfg(unix)]
                let busy = error.raw_os_error() == Some(libc::ETXTBSY);
                #[cfg(not(unix))]
                let busy = false;
                if !busy || attempt + 1 == 6 {
                    return Err(ScreenError::Unavailable(format!(
                        "{what} did not start ({program}): {error}"
                    )));
                }
                std::thread::sleep(wait);
                wait *= 2;
            }
        }
    }
    unreachable!("the loop returns on every path")
}

/// Waits until a desktop's VNC server answers, then drops the probe.
async fn wait_ready(
    vnc: SocketAddr,
    limit: Duration,
    server: &mut Child,
    ready: &ReadyProbe,
) -> Result<(), ScreenError> {
    let started = std::time::Instant::now();
    loop {
        // A server that exited cannot have answered. Polling it here is what
        // makes an occupied port fail instead of serving a desktop this
        // Computer does not own.
        match server.try_wait() {
            Ok(Some(status)) => {
                return Err(ScreenError::Starting(format!(
                    "the X server exited before it answered ({status})"
                )));
            }
            Err(error) => {
                return Err(ScreenError::Starting(format!(
                    "the X server could not be watched: {error}"
                )));
            }
            Ok(None) => {}
        }
        // The port answers only when the socket belongs to this X server. A
        // display left by an earlier channel answers too, and serving it would
        // show another Bot's screen.
        if let Some(pid) = server.id()
            && ready(pid, vnc)
        {
            return Ok(());
        }
        if started.elapsed() > limit {
            return Err(ScreenError::Starting(format!(
                "it did not answer on {vnc} within {:?}",
                limit
            )));
        }
        tokio::time::sleep(READY_INTERVAL).await;
    }
}

/// Whether a process holds the listening socket on `vnc`.
///
/// The kernel knows which socket inode belongs to a listening port and which
/// file descriptors a process holds, so this asks both instead of trusting
/// that a port which answers belongs to the server just started.
#[cfg(target_os = "linux")]
fn owns_listener(pid: u32, peer: SocketAddr) -> bool {
    let inodes = listener_inodes(peer);
    if inodes.is_empty() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let Ok(target) = std::fs::read_link(entry.path()) else {
            return false;
        };
        let text = target.to_string_lossy();
        text.strip_prefix("socket:[")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|inode| inode.parse::<u64>().ok())
            .is_some_and(|inode| inodes.contains(&inode))
    })
}

/// Returns the socket inodes that listen on a port.
#[cfg(target_os = "linux")]
fn listener_inodes(peer: SocketAddr) -> Vec<u64> {
    let mut inodes = Vec::new();
    // Only the table of the connection's own family is read, and only a
    // listener bound to the address the connection reached counts.
    let table = if peer.is_ipv6() {
        "/proc/net/tcp6"
    } else {
        "/proc/net/tcp"
    };
    let Ok(text) = std::fs::read_to_string(table) else {
        return inodes;
    };
    for line in text.lines().skip(1) {
        let columns: Vec<&str> = line.split_whitespace().collect();
        // local_address is `ADDR:PORT` in hex, and state 0A is LISTEN.
        let (Some(address), Some(state), Some(inode)) =
            (columns.get(1), columns.get(3), columns.get(9))
        else {
            continue;
        };
        if *state != "0A" {
            continue;
        }
        let Some((address_hex, port_hex)) = address.rsplit_once(':') else {
            continue;
        };
        if u16::from_str_radix(port_hex, 16) != Ok(peer.port()) {
            continue;
        }
        if decode_address(address_hex, peer) != Some(peer.ip()) {
            continue;
        }
        if let Ok(inode) = inode.parse::<u64>() {
            inodes.push(inode);
        }
    }
    inodes
}

/// Decodes one `/proc/net/tcp{,6}` address and returns it in the shape of the
/// connection's own family, so a port shared by another family never matches.
#[cfg(target_os = "linux")]
fn decode_address(address_hex: &str, peer: SocketAddr) -> Option<std::net::IpAddr> {
    let bytes = address_hex.as_bytes();
    if peer.is_ipv4() {
        // 8 hex digits, the address in network order, reversed per word.
        if bytes.len() != 8 {
            return None;
        }
        let word = |index: usize| -> Option<u32> {
            u32::from_str_radix(std::str::from_utf8(&bytes[index..index + 8]).ok()?, 16).ok()
        };
        let raw = word(0)?;
        let octets = raw.to_le_bytes();
        Some(std::net::IpAddr::V4(std::net::Ipv4Addr::from(octets)))
    } else {
        // 32 hex digits in four 32-bit words; the last two words are the
        // address in network order.
        if bytes.len() != 32 {
            return None;
        }
        let mut octets = [0u8; 16];
        for (word, chunk) in octets.chunks_mut(4).enumerate() {
            let text = std::str::from_utf8(&bytes[word * 8..word * 8 + 8]).ok()?;
            let value = u32::from_str_radix(text, 16).ok()?;
            chunk.copy_from_slice(&value.to_le_bytes());
        }
        Some(std::net::IpAddr::V6(std::net::Ipv6Addr::from(octets)))
    }
}

/// A machine without `/proc` cannot prove who owns a port, so a desktop there
/// trusts the readiness of the programs it started.
#[cfg(not(target_os = "linux"))]
fn owns_listener(_pid: u32, vnc: SocketAddr) -> bool {
    std::net::TcpStream::connect_timeout(&vnc, Duration::from_millis(200)).is_ok()
}

/// Ends a desktop's programs and everything in their process groups.
/// Kills the process group a child led, including members that outlived it.
///
/// `try_wait` reaps the child itself, and its process group id stays valid
/// while another member lives, so a crashed browser's renderers and helpers
/// are still reached.
fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

async fn end(mut children: Vec<Child>) {
    for child in &mut children {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            // The child leads its own process group, so this reaches the
            // windows and helpers it forked.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
            }
        }
    }
    // Give the X server and its clients a moment to remove their sockets
    // themselves before the process groups are killed.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    loop {
        let mut running = false;
        for child in &mut children {
            if child.try_wait().ok().flatten().is_none() {
                running = true;
            }
        }
        if !running || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    for child in &mut children {
        if child.try_wait().ok().flatten().is_none() {
            #[cfg(unix)]
            if let Some(pid) = child.id() {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.start_kill();
        }
    }
    for child in &mut children {
        let _ = child.wait().await;
    }
}

/// Removes the display files a stopped X server may leave behind.
fn clean_display(display: u16) {
    let _ = std::fs::remove_file(format!("/tmp/.X{display}-lock"));
    let _ = std::fs::remove_file(format!("/tmp/.X11-unix/X{display}"));
}

/// Whether a name is one path component a directory can be made from.
fn one_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{DesktopSettings, Desktops, ScreenAddress, ScreenError, one_component};

    fn settings(script: &str) -> DesktopSettings {
        DesktopSettings {
            // Every program of the desktop is one script, so a test needs no X
            // server: the desktop's readiness is the only thing under test.
            server: script.to_owned(),
            window_manager: script.to_owned(),
            browser: script.to_owned(),
            geometry: "640x480".to_owned(),
            frame_rate: 5,
            displays: 90..=90,
            ready_limit: Duration::from_millis(300),
        }
    }

    #[test]
    fn the_browser_keeps_its_profile_in_the_bot_folder() {
        let folder = std::path::Path::new("/workspace/bot-1");
        let command = super::browser_command(&settings("x"), ":90", folder);
        let command = command.as_std();
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let at = args
            .iter()
            .position(|arg| arg.starts_with("--user-data-dir="))
            .expect("the command names the profile");
        assert_eq!(
            args[at],
            format!("--user-data-dir={}", folder.join(".browser").display()),
            "the profile sits beside the Bot's files"
        );
        assert!(args.iter().any(|arg| arg == "--no-sandbox"));
        for (name, value) in command.get_envs() {
            if name == "HOME" {
                assert_eq!(value, Some(folder.as_os_str()), "HOME is the Bot's folder");
            }
            if name == "DISPLAY" {
                assert_eq!(value, Some(std::ffi::OsStr::new(":90")));
            }
        }
    }

    #[test]
    fn a_new_browser_drops_the_stale_profile_lock() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let profile = root.path().join(".browser");
        std::fs::create_dir_all(&profile).expect("the profile folder");
        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            std::fs::write(profile.join(name), b"stale").expect("a stale lock");
        }

        let _ = super::browser_command(&settings("x"), ":90", root.path());

        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            assert!(
                !profile.join(name).exists(),
                "the stale lock is gone before the browser starts"
            );
        }
    }

    fn script(body: &str) -> String {
        // Every script gets its own file, and it appears whole: two tests must
        // never share a path, and a spawn must never see one mid-write.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("neha-screen-{}-{sequence}.sh", std::process::id(),));
        let partial = path.with_extension("writing");
        std::fs::write(&partial, format!("#!/bin/sh\n{body}\n")).expect("the script is written");
        std::fs::rename(&partial, &path).expect("the script is placed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("the script is executable");
        }
        path.to_string_lossy().into_owned()
    }

    /// Returns a script that records one start and stays up.
    fn mark_and_sleep(starts: &std::path::Path) -> String {
        script(&format!("echo start >> {}; sleep 60", starts.display()))
    }

    #[test]
    fn only_the_process_holding_the_port_owns_it() {
        // The test process holds a listening socket: it owns that port, and a
        // child that holds no such socket does not.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address = listener.local_addr().expect("an address");
        assert!(super::owns_listener(std::process::id(), address));
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("a child that holds no socket");
        assert!(!super::owns_listener(child.id(), address));
        let _ = child.kill();
        let _ = child.wait();
        drop(listener);
    }

    #[test]
    fn a_bot_name_is_one_path_component() {
        assert!(one_component("bot-1"));
        assert!(!one_component(""));
        assert!(!one_component(".."));
        assert!(!one_component("a/b"));
        assert!(!one_component("a\\b"));
    }

    #[test]
    fn each_desktop_gets_its_own_display_and_port() {
        assert_eq!(ScreenAddress::of(10).display, 10);
        assert_eq!(ScreenAddress::of(10).vnc.to_string(), "127.0.0.1:5910");
    }

    #[tokio::test]
    async fn a_desktop_that_never_answers_is_refused_and_leaves_nothing_behind() {
        let root = tempfile::tempdir().expect("a temporary root");
        let desktops = Desktops::new(root.path(), settings(&script("exit 0")));
        let error = desktops.ensure("bot-1").await.expect_err("no X server");
        assert!(matches!(error, ScreenError::Starting(_)), "{error}");
        assert!(desktops.address("bot-1").is_none());
    }

    #[tokio::test]
    async fn a_refused_bot_name_starts_nothing() {
        let root = tempfile::tempdir().expect("a temporary root");
        let desktops = Desktops::new(root.path(), settings(&script("exit 0")));
        let error = desktops.ensure("../escape").await.expect_err("not a name");
        assert!(matches!(error, ScreenError::Bot(_)), "{error}");
    }

    #[tokio::test]
    async fn a_started_desktop_is_served_and_stops_with_its_bot() {
        let root = tempfile::tempdir().expect("a temporary root");
        // The lifecycle is what is under test; whether a port answers for the
        // right server is the integration test's business.
        let address = ScreenAddress::of(91);
        let idle = script("sleep 60");
        let settings = DesktopSettings {
            server: idle.clone(),
            window_manager: idle.clone(),
            browser: idle,
            displays: address.display..=address.display,
            ..settings(&script("sleep 60"))
        };
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true));
        let served = desktops
            .ensure("bot-1")
            .await
            .unwrap_or_else(|error| panic!("the desktop did not start: {error}"));
        assert_eq!(served.vnc, address.vnc);
        assert_eq!(desktops.address("bot-1"), Some(served));
        // The Bot's own directory is where its desktop works.
        assert!(root.path().join("bot-1").is_dir());
        desktops.stop("bot-1").await;
        assert!(desktops.address("bot-1").is_none());
    }

    #[tokio::test]
    async fn a_desktop_whose_x_server_gone_is_replaced_for_the_next_viewer() {
        let root = tempfile::tempdir().expect("a temporary root");
        let address = ScreenAddress::of(96);
        let idle = script("sleep 60");
        let settings = DesktopSettings {
            server: idle.clone(),
            window_manager: idle.clone(),
            browser: idle,
            displays: address.display..=address.display,
            ..settings(&script("sleep 60"))
        };
        let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ready = {
            let probes = Arc::clone(&probes);
            std::sync::Arc::new(move |_: u32, _: std::net::SocketAddr| {
                // The first start answers; the second watch's cached check is
                // told the endpoint is gone; the replacement start answers
                // again.
                probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) != 1
            })
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, ready);
        let first = desktops.ensure("bot-1").await.expect("the first desktop");
        // The next watch asks again and is told the endpoint is gone, so the
        // desktop is replaced rather than served.
        let second = desktops
            .ensure("bot-1")
            .await
            .expect("the replacement desktop");
        assert_eq!(first, second);
        // Three probes: the first start, the cached check that failed, and the
        // start that replaced it.
        assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), 3);
        desktops.stop("bot-1").await;
    }

    #[cfg(target_os = "linux")]
    fn wait_until_exited(pid: u32) {
        // `WNOWAIT` reports the exit without reaping it, so the desktop's own
        // `try_wait` still sees the child and reaps it.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(result, 0, "the browser did not exit");
    }

    #[cfg(target_os = "linux")]
    fn process_exists(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_desktop_whose_browser_quit_starts_a_new_one_on_the_same_display() {
        let root = tempfile::tempdir().expect("a temporary root");
        let address = ScreenAddress::of(94);
        let starts = root.path().join("starts");
        let idle = script("sleep 60");
        let settings = DesktopSettings {
            server: idle.clone(),
            window_manager: idle,
            browser: mark_and_sleep(&starts),
            displays: address.display..=address.display,
            ..settings(&script("sleep 60"))
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        let served = desktops.ensure("bot-1").await.expect("the desktop starts");
        let (server, browser) = desktops.pids("bot-1").expect("the desktop is running");
        unsafe {
            libc::kill(browser as i32, libc::SIGKILL);
        }
        // The browser has exited but is not reaped: the next screen action
        // must replace it instead of reporting a missing window.
        wait_until_exited(browser);
        let repaired = desktops
            .ensure("bot-1")
            .await
            .expect("the desktop is repaired");
        assert_eq!(repaired, served, "the display and X server stay");
        let (same_server, replacement) = desktops.pids("bot-1").expect("the desktop is running");
        assert_eq!(same_server, server, "the X server is not replaced");
        assert_ne!(replacement, browser, "the browser is replaced");
        assert!(
            !process_exists(browser),
            "the exited browser is reaped, not left as a zombie"
        );
        // The replacement is spawned, not waited for: give its shell the
        // moment it needs to record the start, without a fixed sleep.
        let mut lines = 0;
        for _ in 0..100 {
            lines = std::fs::read_to_string(&starts)
                .expect("the starts")
                .lines()
                .count();
            if lines == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lines, 2, "the browser was started twice");
        desktops.stop("bot-1").await;
    }

    #[tokio::test]
    async fn attaching_returns_a_stream_to_the_desktop_it_verified() {
        let root = tempfile::tempdir().expect("a temporary root");
        let address = ScreenAddress::of(95);
        let idle = script("sleep 60");
        let settings = DesktopSettings {
            server: idle.clone(),
            window_manager: idle.clone(),
            browser: idle,
            displays: address.display..=address.display,
            ..settings(&script("sleep 60"))
        };
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true));
        // The desktop is up as far as the manager knows; its picture stream
        // is the one the manager opens, so the endpoint is provided here.
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let listener = tokio::net::TcpListener::bind(address.vnc)
            .await
            .expect("the port is free");
        let accepting = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("one viewer");
            drop(stream);
        });
        let (served, stream) = desktops.attach("bot-1").await.expect("attached");
        assert_eq!(served, address);
        drop(stream);
        accepting.abort();
        desktops.stop("bot-1").await;

        // A peer this Computer cannot verify is refused instead of served.
        let address = ScreenAddress::of(98);
        let idle = script("sleep 60");
        let unverified = DesktopSettings {
            server: idle.clone(),
            window_manager: idle.clone(),
            browser: idle,
            displays: address.display..=address.display,
            ..super::tests::settings(&script("sleep 60"))
        };
        let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready = {
            let dead = Arc::clone(&dead);
            std::sync::Arc::new(move |_: u32, _: std::net::SocketAddr| {
                !dead.load(std::sync::atomic::Ordering::SeqCst)
            })
        };
        let desktops = Desktops::new_with_ready(root.path(), unverified, ready);
        desktops.ensure("bot-2").await.expect("the desktop starts");
        let listener = tokio::net::TcpListener::bind(address.vnc)
            .await
            .expect("the port is free");
        let accepting = tokio::spawn(async move {
            let _ = listener.accept().await;
        });
        // The desktop's endpoint no longer answers for it: attach refuses
        // rather than handing the caller a stream it could not verify.
        dead.store(true, std::sync::atomic::Ordering::SeqCst);
        desktops
            .attach("bot-2")
            .await
            .expect_err("an unverifiable screen is refused");
        accepting.abort();
        desktops.stop("bot-2").await;
    }

    #[tokio::test]
    async fn two_viewers_of_one_bot_start_one_desktop() {
        let root = tempfile::tempdir().expect("a temporary root");
        let address = ScreenAddress::of(94);
        // Every start appends a line, so a second desktop for the same Bot
        // would show up here.
        let starts = root.path().join("starts");
        let wm = mark_and_sleep(&starts);
        let settings = DesktopSettings {
            server: script("sleep 60"),
            window_manager: wm.clone(),
            browser: wm,
            displays: address.display..=address.display,
            ..settings(&script("sleep 60"))
        };
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true));
        let (first, second) = tokio::join!(desktops.ensure("bot-1"), desktops.ensure("bot-1"));
        assert_eq!(
            first.expect("the first viewer"),
            second.expect("the second viewer")
        );
        // One start each for the window manager and the browser: the second
        // viewer joined the desktop the first one started.
        assert_eq!(
            std::fs::read_to_string(&starts)
                .map(|lines| lines.lines().count())
                .unwrap_or(0),
            2,
            "one window manager, one browser"
        );
        desktops.stop("bot-1").await;
    }

    #[tokio::test]
    async fn a_display_another_process_listens_on_is_never_served() {
        let root = tempfile::tempdir().expect("a temporary root");
        let Some(address) = free_port(97) else {
            return;
        };
        // Something else holds the display's port and stays up. The VNC
        // server this Computer starts cannot bind it, so the start fails
        // instead of serving the stranger's picture.
        let stranger = std::net::TcpListener::bind(address.vnc).expect("the port is free");
        let settings = DesktopSettings {
            displays: address.display..=address.display,
            ready_limit: Duration::from_millis(300),
            ..settings(&script("sleep 60"))
        };
        let desktops = Desktops::new(root.path(), settings);
        let error = desktops
            .ensure("bot-1")
            .await
            .expect_err("another process holds the display");
        assert!(
            matches!(
                error,
                ScreenError::Unavailable(_) | ScreenError::Starting(_)
            ),
            "{error}"
        );
        drop(stranger);
    }

    #[tokio::test]
    async fn a_shut_down_manager_starts_nothing() {
        let root = tempfile::tempdir().expect("a temporary root");
        let settings = settings(&script("sleep 60"));
        let desktops = Desktops::new(root.path(), settings);
        desktops.shutdown().await;
        let error = desktops.ensure("bot-1").await.expect_err("closed");
        assert!(matches!(error, ScreenError::Unavailable(_)), "{error}");
    }

    /// Returns `display` when its VNC port is free here.
    ///
    /// Each test names its own display: tests run in parallel, and two of them
    /// must never start a stand-in server for the same port.
    fn free_port(display: u16) -> Option<ScreenAddress> {
        let address = ScreenAddress::of(display);
        std::net::TcpListener::bind(address.vnc)
            .is_ok()
            .then_some(address)
    }
}
