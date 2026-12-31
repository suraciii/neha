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

// A Hosted desktop does not run on Windows: the Xvnc path there is compiled
// only so the crate and its channel types stay cross-platform.
#![cfg_attr(windows, allow(dead_code))]
#![cfg_attr(not(target_os = "linux"), allow(unused_mut))]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Duration;

use neha::record::ScreenGeometry;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, Command};

/// How long a desktop gets to answer on its VNC socket by default.
const READY_LIMIT: Duration = Duration::from_secs(20);
/// How long an attached desktop has to send its RFB banner.
///
/// A healthy Xvnc sends its banner in milliseconds; two seconds leaves room
/// for a busy machine while keeping an unresponsive desktop from stalling a
/// viewer before it is rebuilt.
const BANNER_LIMIT: Duration = Duration::from_secs(2);
/// How soon the wait for a starting desktop first looks at its VNC socket.
///
/// Xvnc answers measured in single-digit milliseconds, so the first look is
/// early; a slower machine backs off instead of asking at a fixed slow rate.
const READY_POLL_START: Duration = Duration::from_millis(10);
/// The longest the wait for a starting desktop sleeps between looks.
const READY_POLL_CAP: Duration = Duration::from_millis(50);
/// How often the browser check looks for a mapped window.
const BROWSER_POLL: Duration = Duration::from_millis(20);
/// How long a browser gets to map a window before the desktop is served anyway.
///
/// A real browser maps its window in about half a second, and the desktop is
/// served as soon as it does. Waiting the full window is what a browser that
/// cannot map (no display session, a crashed renderer) costs, and this bound
/// is measured against that: 1200ms added most of a second to every start on
/// a worker whose browser stayed unmapped, while 600ms still lets a healthy
/// browser prove itself before the first picture.
const BROWSER_WINDOW_LIMIT: Duration = Duration::from_millis(600);
/// How long a browser must stay up when there is no X server to ask.
///
/// Unit tests run desktop programs as scripts with no display; a short
/// confirmation replaces the window check there instead of waiting for a
/// window that can never appear.
const BROWSER_LIVENESS: Duration = Duration::from_millis(75);
/// The only environment a desktop's programs see.
const DESKTOP_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// The locale a desktop's browser gets when the Worker process carries none.
const DESKTOP_LANG: &str = "C.UTF-8";
/// The standard proxy variables a Worker container's Chromium reads.
///
/// Only a Worker desktop inherits them: the Supervisor configures
/// `NEHA_WORKER_EGRESS_PROXY` and `saas-egress-proxy` denies direct public
/// egress, so Chromium needs the same six non-empty proxy variables as the
/// Worker's shell. A Local Computer's browser keeps its existing fixed
/// environment and does not inherit daemon proxy variables.
const BROWSER_PROXY_ENV: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
];
/// The displays one Computer hands out by default.
const DISPLAYS: std::ops::RangeInclusive<u16> = 10..=99;
/// What a Hosted desktop reports where this platform cannot run one.
#[cfg(windows)]
const UNSUPPORTED: &str = "this platform cannot run a Hosted desktop";

/// The programs and size a desktop starts with.
#[derive(Clone, Debug)]
pub struct DesktopSettings {
    /// The X server that carries a VNC server, such as `Xvnc`.
    pub server: String,
    /// The window manager.
    pub window_manager: String,
    /// The browser a Bot's screen starts with.
    pub browser: String,
    /// The IBus daemon that composes text for GTK applications, or `None` to
    /// keep the XTest fallback only.
    ///
    /// A Hosted desktop starts one private daemon per display. The daemon is
    /// optional: without it the desktop still starts and input falls back to
    /// the bounded XTest path.
    pub ibus: Option<String>,
    /// The screen size, as the X server spells it.
    pub geometry: String,
    /// The most frames a second the VNC server sends to each viewer.
    pub frame_rate: u32,
    /// The X display numbers this Computer may hand out.
    pub displays: std::ops::RangeInclusive<u16>,
    /// How long a desktop gets to answer on its VNC port.
    pub ready_limit: Duration,
    /// How long a desktop's RFB banner may take to arrive when attaching.
    pub banner_limit: Duration,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            server: "Xvnc".to_owned(),
            window_manager: "openbox".to_owned(),
            browser: "chromium".to_owned(),
            ibus: Some("ibus-daemon".to_owned()),
            geometry: "1280x800".to_owned(),
            frame_rate: 25,
            displays: DISPLAYS,
            ready_limit: READY_LIMIT,
            banner_limit: BANNER_LIMIT,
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
            ibus: default.ibus,
            // The screen size is the Space's Computer setting, not a machine
            // environment override: an unset record reads as the standard
            // tier, so a daemon starts there and the Space restates HD.
            geometry: default.geometry,
            frame_rate: std::env::var("NEHA_SCREEN_FRAME_RATE")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(default.frame_rate),
            displays: default.displays,
            ready_limit: default.ready_limit,
            banner_limit: default.banner_limit,
        }
    }
}

/// Where a desktop's frame stream is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenAddress {
    /// The X display number the desktop runs on.
    pub display: u16,
    /// The private Unix socket its VNC server listens on.
    pub vnc_socket: PathBuf,
}

impl ScreenAddress {
    /// Returns the address for a display number on this machine.
    #[must_use]
    pub fn of(display: u16) -> Self {
        Self {
            display,
            vnc_socket: vnc_socket_path(display),
        }
    }
}

/// The private RFB socket of one display.
///
/// The path names the display so a start, a display probe, and a cleanup can
/// all derive it from the number alone.
fn vnc_socket_path(display: u16) -> PathBuf {
    PathBuf::from(format!("/tmp/neha-vnc-{display}.sock"))
}

/// The scratch `HOME` directory openbox uses for one desktop display.
///
/// Kept under the manager's workspace root so scratch files never spill into
/// the host temporary directory and are removed alongside the display or its
/// workspace root.
fn manager_home_path(root: &Path, display: u16) -> PathBuf {
    root.join(".window-manager")
        .join(format!("display-{display}"))
}

/// The byte stream a viewer receives for one desktop.
///
/// A Hosted desktop serves RFB on a private Unix socket, so nothing it sends
/// crosses a network port. Windows cannot run a Hosted desktop; the placeholder
/// keeps the channel's `Stream` associated type total.
#[derive(Debug)]
pub struct PrefixedStream<S> {
    inner: S,
    prefix: Vec<u8>,
    offset: usize,
}

impl<S> PrefixedStream<S> {
    fn new(inner: S, prefix: Vec<u8>) -> Self {
        Self {
            inner,
            prefix,
            offset: 0,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let me = self.as_mut().get_mut();
        if me.offset < me.prefix.len() {
            let available = me.prefix.len() - me.offset;
            let count = available.min(buf.remaining());
            if count > 0 {
                buf.put_slice(&me.prefix[me.offset..me.offset + count]);
                me.offset += count;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut me.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.as_mut().get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.as_mut().get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.as_mut().get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(unix)]
pub type DesktopStream = PrefixedStream<tokio::net::UnixStream>;
#[cfg(windows)]
pub type DesktopStream = PrefixedStream<tokio::net::TcpStream>;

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
    /// The desktop's X server refused its new size.
    #[error("the screen could not be resized: {0}")]
    Resize(String),
    /// The desktop's X server refused its new size and a desktop that had
    /// already moved could not be restored to its previous size.
    #[error(
        "the screen could not be resized: {0}; a desktop could not be restored to its previous size"
    )]
    ResizeUncertain(String),
}

/// Why one attach connection failed its RFB preflight.
#[cfg(unix)]
struct PreflightFailure {
    reason: &'static str,
    bytes_read: usize,
}

/// Decides whether a starting desktop's VNC socket answers for it.
///
/// The real check is [`desktop_ready`]; a unit test injects its own answer so
/// the desktop lifecycle needs no X server.
type ReadyProbe = std::sync::Arc<dyn Fn(u32, &ScreenAddress) -> bool + Send + Sync>;

/// Resizes one running display; a unit test replaces it to choose failures.
type ResizeProbe = std::sync::Arc<dyn Fn(u16, u16, u16) -> Result<(), ScreenError> + Send + Sync>;

/// One Bot's desktop.
struct Desktop {
    address: ScreenAddress,
    /// The X server, the window manager, and the browser, in start order, plus
    /// the optional private input method.
    ///
    /// The roles are named so a program that quit can be replaced on its own:
    /// a desktop is still a desktop while its X server answers.
    server: Child,
    manager: Child,
    browser: Option<Child>,
    /// The private IBus daemon for this display, when it started.
    #[cfg(target_os = "linux")]
    ibus: Option<Child>,
    /// The in-process engine connected to that daemon. Dropping the handle
    /// stops its thread, so it lives exactly as long as this desktop.
    #[cfg(target_os = "linux")]
    input: Option<Arc<crate::ibus_input::IbusInput>>,
    /// Whether an input method that was running still needs a replacement.
    ///
    /// A repair that is cancelled after taking the old daemon out of the
    /// table leaves this set, so the next ensure retries the rebuild.
    #[cfg(target_os = "linux")]
    input_needs_restart: bool,
    /// The X server's process id, so every later watch can ask whether the
    /// endpoint it is about to use is still this desktop's.
    x_pid: u32,
    /// The parent ends of the browser's anonymous DevTools pipe.
    ///
    /// A fresh browser process owns a fresh pipe; once handed to its
    /// [`crate::browser::BrowserSession`] this slot is empty until a repair
    /// starts another browser.
    browser_pipe: Option<crate::browser::BrowserPipes>,
}

/// The programs a start produced and has not yet handed to the desktop table.
struct StartedDesktop {
    server: Child,
    manager: Child,
    browser: Child,
    browser_pipe: Option<crate::browser::BrowserPipes>,
    #[cfg(target_os = "linux")]
    ibus: Option<Child>,
    #[cfg(target_os = "linux")]
    input: Option<Arc<crate::ibus_input::IbusInput>>,
    x_pid: u32,
}

/// A removed desktop whose process groups are still being torn down.
struct StoppingDesktop {
    display: u16,
    guard: StopGuard,
    children: Vec<Child>,
    #[cfg(target_os = "linux")]
    input: InputGuard,
}

/// Hands an IBus handle to a detached blocking task.
///
/// Dropping the last handle joins the engine thread, which can wait on a D-Bus
/// round trip. Every lifecycle path calls this before a cancellation point, so
/// a cancelled caller can neither join the engine thread on a Tokio worker nor
/// leave the handle to drop inline.
#[cfg(target_os = "linux")]
fn discard_input(input: Option<Arc<crate::ibus_input::IbusInput>>) {
    let Some(input) = input else {
        return;
    };
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        drop(runtime.spawn_blocking(move || drop(input)));
    } else if let Err(error) = std::thread::Builder::new()
        .name("neha-ibus-drop".to_owned())
        .spawn(move || drop(input))
    {
        tracing::warn!(%error, "could not start the IBus drop thread");
    }
}

/// Keeps one starting desktop's IBus handle cancellation-safe.
///
/// A cancelled start (or rollback) drops this guard on a Tokio worker; moving
/// the handle to the blocking pool there keeps the engine-thread join off the
/// worker and out of the cancelling task.
#[cfg(target_os = "linux")]
struct InputGuard(Option<Arc<crate::ibus_input::IbusInput>>);

#[cfg(target_os = "linux")]
impl InputGuard {
    fn new(input: Option<Arc<crate::ibus_input::IbusInput>>) -> Self {
        Self(input)
    }

    fn take(&mut self) -> Option<Arc<crate::ibus_input::IbusInput>> {
        self.0.take()
    }

    fn discard(&mut self) {
        discard_input(self.0.take());
    }
}

#[cfg(target_os = "linux")]
impl Drop for InputGuard {
    fn drop(&mut self) {
        self.discard();
    }
}

/// Every desktop this Computer is running.
pub struct Desktops {
    root: PathBuf,
    settings: DesktopSettings,
    /// Whether desktop browsers inherit the Worker egress proxy variables.
    ///
    /// Only a Worker container channel sets this: its Supervisor injects the
    /// proxy environment and `saas-egress-proxy` denies direct public egress.
    /// A Local Computer keeps its existing fixed environment and does not
    /// inherit daemon proxy variables.
    browser_proxy: bool,
    /// The size a desktop starts at, and the size a running desktop is resized
    /// to when the Space changes the Computer's screen size.
    ///
    /// It starts from the configured geometry and moves only through the
    /// allowlisted [`ScreenGeometry`] tiers.
    geometry: Mutex<String>,
    inner: Mutex<HashMap<String, Desktop>>,
    /// Serializes starts: one Computer brings up one desktop at a time, so two
    /// viewers of the same Bot cannot each start one.
    starting: tokio::sync::Mutex<()>,
    /// Set once the channel that owns these desktops is over: nothing may be
    /// started afterwards.
    closed: std::sync::atomic::AtomicBool,
    /// Whether a socket answers as the desktop's own server.
    ///
    /// `None` uses the real peer-credential check; a unit test replaces it.
    ready_override: Option<ReadyProbe>,
    /// Resizes one display; `None` uses RandR on a Linux X server.
    resize_override: Option<ResizeProbe>,
    /// Per-Bot logical CDP sessions, kept across browser tool calls so refs
    /// and the isolated world survive one command to the next.
    browser_sessions:
        Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<crate::browser::BrowserSession>>>>,
    /// Bots whose semantic browser snapshot went stale because the screen
    /// changed hands or changed size. `perform_browser` clears the snapshot
    /// before the next browser command; a synchronous control or screen
    /// action only records the mark, so it never waits for a browser call.
    browser_stale: Mutex<std::collections::HashSet<String>>,
    /// One-shot test pause inside `replace_browser_locked` after releasing
    /// `self.inner` and taking the old browser out of the table.
    #[cfg(test)]
    browser_replace_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
}

impl Desktops {
    /// Makes a manager for the Workspace root and its settings.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, settings: DesktopSettings) -> Self {
        Self {
            root: root.into(),
            geometry: Mutex::new(settings.geometry.clone()),
            settings,
            browser_proxy: false,
            inner: Mutex::new(HashMap::new()),
            starting: tokio::sync::Mutex::new(()),
            closed: std::sync::atomic::AtomicBool::new(false),
            ready_override: None,
            resize_override: None,
            browser_sessions: Mutex::new(HashMap::new()),
            browser_stale: Mutex::new(std::collections::HashSet::new()),
            #[cfg(test)]
            browser_replace_pause: Mutex::new(None),
        }
    }

    /// Makes every desktop browser inherit the Worker egress proxy variables.
    ///
    /// A Worker container's Supervisor injects the proxy environment, so its
    /// Chromium needs the same proxy to reach the internet. A Local Computer
    /// leaves this off even when its daemon process carries proxy variables;
    /// its browser keeps its existing fixed environment.
    #[must_use]
    pub fn with_browser_proxy(mut self, browser_proxy: bool) -> Self {
        self.browser_proxy = browser_proxy;
        self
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
        manager.ready_override = Some(ready);
        manager
    }

    /// Replaces the real RandR call with a test's resize behavior.
    ///
    /// A unit test uses this to make one display fail deterministically and
    /// observe the rollback of the displays that had already moved.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    #[must_use]
    pub fn with_resize_for_test(
        mut self,
        resize: impl Fn(u16, u16, u16) -> Result<(), ScreenError> + Send + Sync + 'static,
    ) -> Self {
        self.resize_override = Some(std::sync::Arc::new(resize));
        self
    }

    /// Moves every Bot desktop on this Computer to the resolution tier the
    /// Space named.
    ///
    /// The tier applies to the desktops running now and to every desktop a
    /// later start creates. If a running X server refuses the resize, every
    /// display that already moved is restored to the previous geometry and the
    /// previous tier stays in force for later starts. When a display cannot be
    /// restored, the returned error is [`ScreenError::ResizeUncertain`] so the
    /// caller closes the channel and the reconnect restates the recorded size.
    pub async fn set_geometry(&self, geometry: ScreenGeometry) -> Result<(), ScreenError> {
        let (width, height) = geometry.pixels();
        // Serialize with starts so a desktop cannot start at the old size while
        // this change is in flight.
        let _one_start = self.starting.lock().await;
        // A resized screen invalidates every semantic browser snapshot: the
        // page's viewport and element geometry changed under the old refs.
        self.invalidate_all_browser_snapshots();
        let previous = self
            .geometry
            .lock()
            .expect("the desktop geometry lock is not poisoned")
            .clone();
        let previous_pixels = desktop_geometry_pixels(&previous);
        let mut displays: Vec<u16> = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned")
            .values()
            .map(|desktop| desktop.address.display)
            .collect();
        displays.sort_unstable();
        let mut resized = Vec::new();
        let mut failure = None;
        for display in displays {
            match self.resize_display(display, width, height).await {
                Ok(()) => resized.push(display),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = failure {
            let message = resize_message(error);
            let restored = match (previous_pixels, resized.is_empty()) {
                (_, true) => true,
                (Some((old_width, old_height)), false) => {
                    let mut restored = true;
                    for display in resized {
                        if self
                            .resize_display(display, old_width, old_height)
                            .await
                            .is_err()
                        {
                            restored = false;
                        }
                    }
                    restored
                }
                (None, false) => false,
            };
            return Err(if restored {
                ScreenError::Resize(message)
            } else {
                ScreenError::ResizeUncertain(message)
            });
        }
        *self
            .geometry
            .lock()
            .expect("the desktop geometry lock is not poisoned") = format!("{width}x{height}");
        Ok(())
    }

    /// Resizes one running display, or a unit test's replacement for it.
    ///
    /// The real RandR call opens an X connection and may block, so it runs on
    /// the blocking pool instead of stalling the channel's async tasks.
    async fn resize_display(
        &self,
        display: u16,
        width: u16,
        height: u16,
    ) -> Result<(), ScreenError> {
        match &self.resize_override {
            Some(resize) => resize(display, width, height),
            None => {
                match tokio::task::spawn_blocking(move || resize_display(display, width, height))
                    .await
                {
                    Ok(result) => result,
                    Err(error) => Err(ScreenError::Resize(format!(
                        "the display resize task failed: {error}"
                    ))),
                }
            }
        }
    }

    /// Returns the desktop's address, starting the desktop when it is not up.
    ///
    /// The first caller starts it and waits until its VNC server answers; a
    /// second caller for the same Bot waits for the same start. A manager that
    /// was shut down starts nothing: the channel that owned it is over.
    pub async fn ensure(&self, bot: &str) -> Result<ScreenAddress, ScreenError> {
        if !one_component(bot) {
            return Err(ScreenError::Bot(bot.to_owned()));
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }
        #[cfg(unix)]
        return self.ensure_started(bot).await;
        // A Hosted desktop needs Xvnc and its private Unix socket, which
        // Windows does not run; it fails closed instead of starting one.
        #[cfg(windows)]
        Err(ScreenError::Unavailable(UNSUPPORTED.to_owned()))
    }

    /// Starts or returns one Bot's desktop on a platform that can run Xvnc.
    #[cfg(unix)]
    async fn ensure_started(&self, bot: &str) -> Result<ScreenAddress, ScreenError> {
        // Two viewers of one Bot wait for the same start instead of racing to
        // start two desktops for it.
        let _one_start = self.starting.lock().await;
        self.ensure_locked(bot).await
    }

    /// Starts or returns one Bot's desktop while the caller holds the start
    /// lock.
    #[cfg(unix)]
    async fn ensure_locked(&self, bot: &str) -> Result<ScreenAddress, ScreenError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }
        // A desktop whose X server is gone serves nobody: its display may now
        // belong to another process, so it is replaced instead of cached.
        let stale = {
            let mut inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            match inner.get_mut(bot) {
                Some(desktop) => !self.cached_desktop_healthy(desktop),
                None => false,
            }
        };
        if stale {
            self.stop(bot).await;
        } else if self.address(bot).is_some() {
            // A desktop keeps its display while its X server answers. The
            // window manager or the browser may have quit under it (OOM, a
            // Bot's `pkill`, a crash): replace the program here instead of
            // serving a screen that will never show a window.
            let repaired = self.repair(bot).await;
            match repaired {
                Ok(Some((address, restarted))) => {
                    if restarted {
                        // A new browser owns a new anonymous pipe; the old
                        // session can never speak to it.
                        self.clear_browser_session(bot);
                    }
                    return Ok(address);
                }
                // The desktop was stopped while the input method was being
                // rebuilt. A shutdown must report Unavailable; otherwise a new
                // desktop is started below instead of returning the stale
                // cached address.
                Ok(None) => {
                    if self.closed.load(Ordering::SeqCst) {
                        return Err(ScreenError::Unavailable(
                            "this Computer stopped serving screens".to_owned(),
                        ));
                    }
                }
                // A program this Computer cannot start again leaves the
                // desktop unusable: the whole group is replaced below. A
                // shutdown stops immediately instead of starting a doomed
                // replacement desktop.
                Err(ScreenError::Unavailable(reason)) if self.closed.load(Ordering::SeqCst) => {
                    return Err(ScreenError::Unavailable(reason));
                }
                Err(_) => self.stop(bot).await,
            }
        }
        let display = self.free_display().await?;
        let folder = self.root.join(bot);
        tokio::fs::create_dir_all(&folder)
            .await
            .map_err(|error| ScreenError::Starting(format!("{}: {error}", folder.display())))?;
        let address = ScreenAddress::of(display);
        let started = match self.spawn(bot, &folder, &address).await {
            Ok(started) => started,
            Err(error) => {
                clean_display(&self.root, display).await;
                return Err(error);
            }
        };
        // A shutdown may have run while the desktop was starting: its display
        // must not enter the table after the drain, or it would outlive the
        // channel that owns it.
        if self.closed.load(Ordering::SeqCst) {
            let manager_home = manager_home_path(&self.root, display);
            let mut guard = StartGuard::for_display(manager_home.clone());
            let mut children = vec![started.server, started.manager, started.browser];
            #[cfg(target_os = "linux")]
            if let Some(ibus) = started.ibus {
                children.push(ibus);
            }
            for child in &children {
                guard.watch(child);
            }
            #[cfg(target_os = "linux")]
            let mut input = InputGuard::new(started.input);
            end(children).await;
            clean_display(&self.root, display).await;
            let _ = std::fs::remove_dir_all(&manager_home);
            #[cfg(target_os = "linux")]
            input.discard();
            guard.disarm();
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
                address: address.clone(),
                server: started.server,
                manager: started.manager,
                browser: Some(started.browser),
                #[cfg(target_os = "linux")]
                ibus: started.ibus,
                #[cfg(target_os = "linux")]
                input: started.input,
                #[cfg(target_os = "linux")]
                input_needs_restart: false,
                x_pid: started.x_pid,
                browser_pipe: started.browser_pipe,
            },
        );
        Ok(address)
    }

    /// Whether a cached desktop is still worth serving.
    ///
    /// The hot path must never connect to the VNC socket: a connect-and-drop
    /// counts as a failed VNC authentication and can blacklist the socket.
    /// Process and socket existence answer cheaply here; the startup wait and
    /// attach verify peer credentials on the connection they keep.
    fn cached_desktop_healthy(&self, desktop: &mut Desktop) -> bool {
        if let Some(probe) = &self.ready_override {
            return probe(desktop.x_pid, &desktop.address);
        }
        match desktop.server.try_wait() {
            Ok(None) => {}
            _ => return false,
        }
        if !process_is_alive(desktop.x_pid as i32) {
            return false;
        }
        vnc_socket_exists(&desktop.address.vnc_socket)
    }

    /// Returns whether a socket belongs to the X server this Computer started.
    ///
    /// The real rule connects to the display's private socket and asks the
    /// kernel who accepted: `SO_PEERCRED` names the peer's process at connect
    /// time, so a display left by an earlier channel cannot answer for this
    /// one. A unit test supplies its own answer.
    async fn ready(&self, pid: u32, address: &ScreenAddress) -> bool {
        match &self.ready_override {
            Some(probe) => probe(pid, address),
            None => desktop_ready(pid, address).await,
        }
    }

    /// Replaces an input method that quit, then a window manager or browser.
    ///
    /// Both the input-method rebuild and browser replacement wait on child
    /// processes without holding the desktop-table lock, and re-verify that
    /// the same healthy X server still owns the display before attaching the
    /// replacement.
    async fn repair(&self, bot: &str) -> Result<Option<(ScreenAddress, bool)>, ScreenError> {
        #[cfg(target_os = "linux")]
        self.restore_input_method(bot).await?;
        {
            let mut inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            let Some(desktop) = inner.get_mut(bot) else {
                return Ok(None);
            };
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
                    manager_command(
                        &self.root,
                        &self.settings,
                        &display,
                        desktop.address.display,
                    ),
                    "the window manager",
                )?;
            }
        }
        self.replace_browser_locked(bot, true).await
    }

    /// Replaces one desktop's browser while keeping its X server and window
    /// manager, without holding `self.inner` across reaping or settling.
    ///
    /// The caller must hold `self.starting`. When `only_if_exited` is true, a
    /// still-running browser is left untouched and `Ok(Some((address, false)))`
    /// is returned.
    async fn replace_browser_locked(
        &self,
        bot: &str,
        only_if_exited: bool,
    ) -> Result<Option<(ScreenAddress, bool)>, ScreenError> {
        let taken = {
            if self.closed.load(Ordering::SeqCst) {
                return Err(ScreenError::Unavailable(
                    "this Computer stopped serving screens".to_owned(),
                ));
            }
            let mut inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            let Some(desktop) = inner.get_mut(bot) else {
                return Ok(None);
            };
            if !self.cached_desktop_healthy(desktop) {
                return Err(ScreenError::Starting(
                    "the desktop X server is no longer running".to_owned(),
                ));
            }
            let (browser_pid, already_exited) = match desktop.browser.as_mut() {
                Some(browser) => {
                    let pid = browser.id();
                    let exited = browser.try_wait().map_err(|error| {
                        ScreenError::Starting(format!("the browser could not be watched: {error}"))
                    })?;
                    if only_if_exited && exited.is_none() {
                        return Ok(Some((desktop.address.clone(), false)));
                    }
                    (pid, exited.is_some())
                }
                None => (None, true),
            };
            let old_browser = desktop.browser.take();
            desktop.browser_pipe = None;
            let address = desktop.address.clone();
            let display = address.display;
            let x_pid = desktop.x_pid;
            #[cfg(target_os = "linux")]
            let ibus_address = desktop
                .input
                .as_ref()
                .map(|_| crate::ibus_input::address(display));
            #[cfg(not(target_os = "linux"))]
            let ibus_address: Option<String> = None;
            (
                old_browser,
                browser_pid,
                already_exited,
                address,
                display,
                x_pid,
                ibus_address,
            )
        };
        let (old_browser, browser_pid, already_exited, address, display, x_pid, ibus_address) =
            taken;

        #[cfg(test)]
        {
            let pause = self
                .browser_replace_pause
                .lock()
                .expect("the pause lock is not poisoned")
                .take();
            if let Some((entered, release)) = pause {
                let _ = entered.send(());
                let _ = release.await;
            }
        }

        kill_browser_and_reap(
            old_browser,
            browser_pid,
            already_exited,
            Duration::from_millis(500),
        )
        .await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }

        let folder = self.root.join(bot);
        let (mut browser, pipe) = start_browser(browser_command(
            &self.settings,
            display,
            &folder,
            self.browser_proxy,
            ibus_address.as_deref(),
        ))?;
        let mut guard = StartGuard::new();
        guard.watch(&browser);
        if let Err(error) = settle_browser(&format!(":{display}"), &mut browser).await {
            end(vec![browser]).await;
            guard.disarm();
            return Err(error);
        }

        let attach_result = {
            if self.closed.load(Ordering::SeqCst) {
                Err(ScreenError::Unavailable(
                    "this Computer stopped serving screens".to_owned(),
                ))
            } else {
                let mut inner = self
                    .inner
                    .lock()
                    .expect("the desktop table is not poisoned");
                match inner.get_mut(bot) {
                    Some(desktop) => {
                        if desktop.x_pid == x_pid
                            && desktop.address.display == display
                            && self.cached_desktop_healthy(desktop)
                        {
                            desktop.browser = Some(browser);
                            desktop.browser_pipe = Some(pipe);
                            guard.disarm();
                            return Ok(Some((address, true)));
                        }
                        Err(ScreenError::Starting(
                            "the desktop X server is no longer running".to_owned(),
                        ))
                    }
                    None => Err(ScreenError::Starting(
                        "the desktop is not running".to_owned(),
                    )),
                }
            }
        };
        drop(pipe);
        end(vec![browser]).await;
        guard.disarm();
        attach_result
    }

    /// Restarts only a desktop's browser on the same display and profile.
    ///
    /// A lost DevTools pipe needs a fresh Chromium, not a fresh X server: a
    /// viewer may be watching the desktop, and replacing Xvnc would interrupt
    /// it.
    async fn restart_browser(&self, bot: &str) -> Result<(), ScreenError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }
        let _one_start = self.starting.lock().await;
        match self.replace_browser_locked(bot, false).await? {
            Some(_) => Ok(()),
            None => Err(ScreenError::Starting(
                "the desktop is not running".to_owned(),
            )),
        }
    }

    /// Restarts the private input method when its daemon exited.
    ///
    /// The old engine handle is dropped and the replacement engine is started
    /// without holding the desktop-table lock. If the Bot's desktop was
    /// stopped or replaced meanwhile, the new instance is ended instead of
    /// being attached to a different X server.
    #[cfg(target_os = "linux")]
    async fn restore_input_method(&self, bot: &str) -> Result<(), ScreenError> {
        let exited = {
            let mut inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            let Some(desktop) = inner.get_mut(bot) else {
                return Ok(());
            };
            let ibus_pid = if let Some(ibus) = desktop.ibus.as_mut() {
                // Capture the group id before `try_wait` reaps the leader;
                // after reaping, `id()` returns None.
                let ibus_pid = ibus.id();
                let exited = ibus.try_wait().map_err(|error| {
                    ScreenError::Starting(format!("the input method could not be watched: {error}"))
                })?;
                if exited.is_none() {
                    return Ok(());
                }
                ibus_pid
            } else if desktop.input_needs_restart {
                None
            } else {
                return Ok(());
            };
            desktop.ibus = None;
            let old_input = desktop.input.take();
            desktop.input_needs_restart = true;
            (desktop.address.display, desktop.x_pid, ibus_pid, old_input)
        };
        let (display, x_pid, ibus_pid, old_input) = exited;
        kill_group(ibus_pid);
        // Dropping the old handle stops its engine thread. The browser keeps
        // the same private address, so a live Chromium can reconnect to the
        // replacement daemon.
        discard_input(old_input);
        let (ibus, input) = start_input_method(&self.settings, display).await;
        let mut ibus = ibus;
        let mut input = input;
        let attached = {
            let mut inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            let same_desktop = inner.get(bot).is_some_and(|desktop| {
                desktop.x_pid == x_pid && desktop.address.display == display
            });
            if same_desktop {
                let desktop = inner.get_mut(bot).expect("the desktop was just found");
                desktop.ibus = ibus.take();
                desktop.input = input.take();
                desktop.input_needs_restart = false;
                true
            } else {
                false
            }
        };
        if attached {
            return Ok(());
        }
        let directory = crate::ibus_input::bus_path(display)
            .parent()
            .expect("the IBus socket has a parent directory")
            .to_path_buf();
        let cleanup = tokio::spawn(async move {
            if let Some(child) = ibus {
                end(vec![child]).await;
            }
            let _ = tokio::fs::remove_dir_all(&directory).await;
            discard_input(input);
        });
        let _ = cleanup.await;
        Ok(())
    }

    /// Returns the first display whose number is free.
    ///
    /// A display whose lock names a live process, or whose RFB socket already
    /// answers, belongs to a server this manager does not hold: a desktop left
    /// by an earlier channel. Serving it would show another Bot's screen, so
    /// that display is skipped. A socket file no server answers on is stale,
    /// and is removed so a crashed run cannot make its display unusable.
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
            if !claim_display(&display_files(&self.root, display)).await {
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
    /// process that took the socket in between.
    #[cfg(unix)]
    pub async fn attach(&self, bot: &str) -> Result<(ScreenAddress, DesktopStream), ScreenError> {
        if !one_component(bot) {
            return Err(ScreenError::Bot(bot.to_owned()));
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(ScreenError::Unavailable(
                "this Computer stopped serving screens".to_owned(),
            ));
        }
        let _one_start = self.starting.lock().await;
        let address = self.ensure_locked(bot).await?;
        match self.connect_desktop(bot, &address).await {
            Ok(stream) => Ok((address, stream)),
            Err(failure) => {
                tracing::warn!(
                    target: "neha::computer::screen",
                    event = "computer.screen.desktop_rebuilding",
                    bot_id = %bot,
                    display = address.display,
                    reason = failure.reason,
                    bytes_read = failure.bytes_read,
                    "the desktop screen failed its RFB check; rebuilding it once"
                );
                self.stop(bot).await;
                if self.closed.load(Ordering::SeqCst) {
                    return Err(ScreenError::Unavailable(
                        "this Computer stopped serving screens".to_owned(),
                    ));
                }
                let rebuilt = self.ensure_locked(bot).await?;
                let stream = self
                    .connect_desktop(bot, &rebuilt)
                    .await
                    .map_err(|failure| {
                        ScreenError::Starting(format!(
                            "the screen did not pass its RFB check after rebuilding ({} after {} bytes)",
                            failure.reason, failure.bytes_read
                        ))
                    })?;
                Ok((rebuilt, stream))
            }
        }
    }

    /// Opens and validates one connection to a desktop's VNC socket.
    ///
    /// The single connection proves its peer belongs to the X server this
    /// Computer started, then reads the RFB banner before the stream is handed
    /// to the bridge. The banner bytes are replayed through the returned
    /// stream so no bytes are lost and the socket is never opened twice.
    #[cfg(unix)]
    async fn connect_desktop(
        &self,
        bot: &str,
        address: &ScreenAddress,
    ) -> Result<DesktopStream, PreflightFailure> {
        let mut stream = tokio::net::UnixStream::connect(&address.vnc_socket)
            .await
            .map_err(|_| PreflightFailure {
                reason: "connect_failed",
                bytes_read: 0,
            })?;
        let owner = {
            let inner = self
                .inner
                .lock()
                .expect("the desktop table is not poisoned");
            inner.get(bot).map(|desktop| desktop.x_pid)
        };
        if !owner.is_some_and(|pid| stream_is_from(pid, &stream)) {
            return Err(PreflightFailure {
                reason: "untrusted_peer",
                bytes_read: 0,
            });
        }
        let banner = read_rfb_banner(&mut stream, self.settings.banner_limit).await?;
        if !banner.starts_with(b"RFB ") || banner == *b"RFB 003.003\n" {
            return Err(PreflightFailure {
                reason: if banner.starts_with(b"RFB ") {
                    "rejected_banner"
                } else {
                    "invalid_banner"
                },
                bytes_read: banner.len(),
            });
        }
        Ok(PrefixedStream::new(stream, banner.to_vec()))
    }

    /// A Hosted desktop needs Xvnc, which Windows does not run.
    #[cfg(windows)]
    pub async fn attach(&self, _bot: &str) -> Result<(ScreenAddress, DesktopStream), ScreenError> {
        Err(ScreenError::Unavailable(UNSUPPORTED.to_owned()))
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
            .map(|desktop| desktop.address.clone())
    }

    /// Runs one Hosted browser semantic command through the Bot's CDP session.
    ///
    /// The session lives in the daemon so refs and the isolated world survive
    /// one tool call to the next. Its anonymous pipe belongs to the Chromium
    /// that was spawned with it, so a lost pipe rebuilds the desktop's browser
    /// before the command is retried once.
    pub(crate) async fn perform_browser(
        &self,
        bot: &str,
        bot_folder: Option<&str>,
        command: &crate::screen_driver::ScreenCommand,
    ) -> Result<crate::screen_backend::ScreenOutput, String> {
        for attempt in 0..2 {
            let session = {
                let mut sessions = self
                    .browser_sessions
                    .lock()
                    .expect("the browser session table is not poisoned");
                std::sync::Arc::clone(sessions.entry(bot.to_owned()).or_insert_with(|| {
                    std::sync::Arc::new(tokio::sync::Mutex::new(
                        crate::browser::BrowserSession::new(),
                    ))
                }))
            };
            let mut guard = session.lock().await;
            if guard.needs_restart() {
                drop(guard);
                drop(session);
                if attempt == 0 {
                    // A cancelled or failed RPC dropped the pipe. A new pipe
                    // needs a new Chromium; restarting only the browser keeps
                    // the X server and any watching viewer intact. If the
                    // browser cannot be replaced, fall back to rebuilding the
                    // whole desktop once.
                    match self.restart_browser(bot).await {
                        Ok(()) => self.clear_browser_session(bot),
                        Err(ScreenError::Unavailable(reason)) => {
                            return Err(ScreenError::Unavailable(reason).to_string());
                        }
                        Err(_) => {
                            self.stop(bot).await;
                            self.ensure(bot).await.map_err(|error| error.to_string())?;
                        }
                    }
                    continue;
                }
                return Err(
                    "browser tools are unavailable: the browser connection was lost and could not be re-established; try again or ask the User to reopen the browser"
                        .to_owned(),
                );
            }
            let pipes = {
                let mut inner = self
                    .inner
                    .lock()
                    .expect("the desktop table is not poisoned");
                inner
                    .get_mut(bot)
                    .and_then(|desktop| desktop.browser_pipe.take())
            };
            if let Some(pipes) = pipes {
                guard.attach(pipes)?;
            }
            let stale = self
                .browser_stale
                .lock()
                .ok()
                .is_some_and(|mut stale| stale.remove(bot));
            if stale {
                guard.invalidate_snapshot();
            }
            return crate::browser::perform(&mut guard, bot, bot_folder, &self.root, command)
                .await
                .map(crate::screen_backend::ScreenOutput::Text);
        }
        Err("browser tools are unavailable: the browser could not be started".to_owned())
    }

    /// Marks one Bot's semantic browser snapshot stale.
    ///
    /// Used when Take Control takes or leaves the screen, a `screen_act`
    /// input changes it, or the screen is resized: the next browser command
    /// must take a fresh snapshot before acting on old refs.
    pub(crate) fn invalidate_browser_snapshot(&self, bot: &str) {
        if let Ok(mut stale) = self.browser_stale.lock() {
            stale.insert(bot.to_owned());
        }
    }

    /// Marks every running Bot's semantic browser snapshot stale.
    pub(crate) fn invalidate_all_browser_snapshots(&self) {
        let mut bots = Vec::new();
        if let Ok(sessions) = self.browser_sessions.lock() {
            for bot in sessions.keys() {
                bots.push(bot.clone());
            }
        }
        if let Ok(inner) = self.inner.lock() {
            for bot in inner.keys() {
                bots.push(bot.clone());
            }
        }
        if let Ok(mut stale) = self.browser_stale.lock() {
            for bot in bots {
                stale.insert(bot);
            }
        }
    }

    /// Forgets one Bot's browser session when its browser process is replaced.
    fn clear_browser_session(&self, bot: &str) {
        if let Ok(mut sessions) = self.browser_sessions.lock() {
            sessions.remove(bot);
        }
        if let Ok(mut stale) = self.browser_stale.lock() {
            stale.remove(bot);
        }
    }

    /// Returns the Bots whose desktops are running now, without starting any.
    ///
    /// The channel that owns this manager decides how many it keeps; this is
    /// the count and the candidate set it needs, and it holds no policy.
    #[must_use]
    pub fn running_bots(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("the desktop table is not poisoned")
            .keys()
            .cloned()
            .collect()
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
                    desktop
                        .browser
                        .as_ref()
                        .and_then(Child::id)
                        .unwrap_or_default(),
                )
            })
    }

    /// The private input-method handle for one running desktop.
    #[cfg(all(target_os = "linux", any(test, feature = "test-support")))]
    pub(crate) fn input_method(&self, bot: &str) -> Option<Arc<crate::ibus_input::IbusInput>> {
        self.inner
            .lock()
            .expect("the desktop table is not poisoned")
            .get(bot)
            .and_then(|desktop| desktop.input.clone())
    }

    /// The private engine and the browser process group it may receive text
    /// through, when this desktop has both.
    ///
    /// Whether the browser currently owns X keyboard focus is checked by the
    /// caller's open driver; the engine's own FocusIn/Out state alone cannot
    /// distinguish the browser from an xterm that never registered with IBus.
    #[cfg(target_os = "linux")]
    pub(crate) fn text_input_method(
        &self,
        bot: &str,
    ) -> Option<(Arc<crate::ibus_input::IbusInput>, u32)> {
        let inner = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned");
        let desktop = inner.get(bot)?;
        let input = desktop.input.clone()?;
        let browser = desktop.browser.as_ref().and_then(Child::id)?;
        Some((input, browser))
    }

    /// Whether this desktop actually registered its input-method engine.
    ///
    /// Integration tests use this to prove the IBus path ran instead of
    /// silently falling back to XTest.
    #[cfg(any(test, feature = "test-support"))]
    pub fn input_method_ready(&self, bot: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.input_method(bot).is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = bot;
            false
        }
    }

    /// Whether this desktop's private input-method engine currently has focus.
    ///
    /// Integration tests wait for this after focusing Chromium so composed text
    /// does not race GTK's asynchronous IBus `FocusIn` round-trip and silently
    /// fall back to XTest keycode borrowing.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn input_method_focused_for_test(&self, bot: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.input_method(bot).is_some_and(|input| input.focused())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = bot;
            false
        }
    }

    /// Returns the X server's, the manager's, and the browser's process ids,
    /// for a test.
    #[cfg(test)]
    fn group_pids(&self, bot: &str) -> Option<[u32; 3]> {
        self.inner
            .lock()
            .expect("the desktop table is not poisoned")
            .get(bot)
            .map(|desktop| {
                [
                    desktop.server.id().unwrap_or_default(),
                    desktop.manager.id().unwrap_or_default(),
                    desktop
                        .browser
                        .as_ref()
                        .and_then(Child::id)
                        .unwrap_or_default(),
                ]
            })
    }

    /// Returns the private input method's process id, for a test.
    #[cfg(all(test, target_os = "linux"))]
    fn input_method_pid(&self, bot: &str) -> Option<u32> {
        self.inner
            .lock()
            .expect("the desktop table is not poisoned")
            .get(bot)
            .and_then(|desktop| desktop.ibus.as_ref().and_then(Child::id))
    }

    /// Stops a Bot's desktop and everything it started.
    pub async fn stop(&self, bot: &str) {
        if let Ok(mut sessions) = self.browser_sessions.lock() {
            sessions.remove(bot);
        }
        if let Ok(mut stale) = self.browser_stale.lock() {
            stale.remove(bot);
        }
        let desktop = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned")
            .remove(bot);
        if let Some(desktop) = desktop {
            let display = desktop.address.display;
            let manager_home = manager_home_path(&self.root, display);
            // The desktop is already out of the table, so a cancelled stop (an
            // eviction dropped inside an action) must still kill its groups:
            // otherwise Xvnc, openbox, Chromium, and the input method outlive
            // the bound by name.
            let mut guard = StopGuard::watch(&desktop, manager_home.clone());
            let mut children = vec![desktop.server, desktop.manager];
            if let Some(browser) = desktop.browser {
                children.push(browser);
            }
            #[cfg(target_os = "linux")]
            if let Some(ibus) = desktop.ibus {
                children.push(ibus);
            }
            #[cfg(target_os = "linux")]
            let mut input = InputGuard::new(desktop.input);
            end(children).await;
            // Keep the input method's display lock until its directory is
            // cleaned, so a replacement start cannot race this teardown.
            clean_display(&self.root, display).await;
            let _ = std::fs::remove_dir_all(&manager_home);
            #[cfg(target_os = "linux")]
            input.discard();
            guard.disarm();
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
        if let Ok(mut sessions) = self.browser_sessions.lock() {
            sessions.clear();
        }
        if let Ok(mut stale) = self.browser_stale.lock() {
            stale.clear();
        }
        let desktops: Vec<Desktop> = self
            .inner
            .lock()
            .expect("the desktop table is not poisoned")
            .drain()
            .map(|(_, desktop)| desktop)
            .collect();
        // Every drained desktop is guarded before the first await: a cancelled
        // shutdown must still kill the groups of the desktops the loop has not
        // reached yet, not only the one it is tearing down now.
        let guarded: Vec<StoppingDesktop> = desktops
            .into_iter()
            .map(|desktop| {
                let manager_home = manager_home_path(&self.root, desktop.address.display);
                let guard = StopGuard::watch(&desktop, manager_home);
                let mut children = vec![desktop.server, desktop.manager];
                if let Some(browser) = desktop.browser {
                    children.push(browser);
                }
                #[cfg(target_os = "linux")]
                if let Some(ibus) = desktop.ibus {
                    children.push(ibus);
                }
                #[cfg(target_os = "linux")]
                let input = InputGuard::new(desktop.input);
                StoppingDesktop {
                    display: desktop.address.display,
                    guard,
                    children,
                    #[cfg(target_os = "linux")]
                    input,
                }
            })
            .collect();
        for mut desktop in guarded {
            end(desktop.children).await;
            let display = desktop.display;
            // Hold the input method's display lock until the directory is
            // cleaned, so a replacement start cannot race this teardown.
            clean_display(&self.root, display).await;
            let _ = std::fs::remove_dir_all(manager_home_path(&self.root, display));
            #[cfg(target_os = "linux")]
            desktop.input.discard();
            let mut guard = desktop.guard;
            guard.disarm();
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
        address: &ScreenAddress,
    ) -> Result<StartedDesktop, ScreenError> {
        let display = format!(":{}", address.display);
        let geometry = self
            .geometry
            .lock()
            .expect("the desktop geometry lock is not poisoned")
            .clone();
        let mut server = Command::new(&self.settings.server);
        server
            .env_clear()
            .env("PATH", DESKTOP_PATH)
            .arg(&display)
            .args(["-geometry", &geometry])
            .args(["-depth", "24"])
            // The desktop serves RFB on a private Unix socket instead of a
            // network port. `-rfbport -1` keeps the TCP listener shut, and the
            // mode lets only this user's process connect.
            .args(["-rfbport", "-1"])
            .arg("-rfbunixpath")
            .arg(&address.vnc_socket)
            .args(["-rfbunixmode", "0600"])
            .args(["-SecurityTypes", "None"])
            // The socket is private to this Worker's user. TigerVNC's peer
            // blacklist would otherwise lock out our own viewer after a few
            // unauthenticated short connections.
            .arg("-UseBlacklist=0")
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
        let manager_home = manager_home_path(&self.root, address.display);
        let mut guard = StartGuard::for_display(manager_home.clone());
        let mut x_server = start(server, "the X server")?;
        guard.watch(&x_server);
        let x_pid = x_server.id().unwrap_or_default();
        // A desktop's clients wait for their X server: a window manager that
        // starts before it retries, and a browser may simply quit. Readiness
        // is the X server this Computer started binding its own socket.
        if let Err(error) =
            wait_ready(address, self.settings.ready_limit, &mut x_server, self).await
        {
            end(vec![x_server]).await;
            clean_display(&self.root, address.display).await;
            let _ = std::fs::remove_dir_all(&manager_home);
            return Err(error);
        }
        #[cfg(target_os = "linux")]
        let (ibus, input) = start_input_method(&self.settings, address.display).await;
        #[cfg(target_os = "linux")]
        if let Some(child) = &ibus {
            guard.watch(child);
        }
        #[cfg(target_os = "linux")]
        let mut input = InputGuard::new(input);
        let manager = match start(
            manager_command(&self.root, &self.settings, &display, address.display),
            "the window manager",
        ) {
            Ok(child) => {
                guard.watch(&child);
                // Do not let the browser map before the manager owns the
                // display: such a window can stay unmapped forever.
                let _ = crate::screen_driver::wait_for_window_manager(
                    &display,
                    Duration::from_secs(10),
                )
                .await;
                child
            }
            Err(error) => {
                let mut children = vec![x_server];
                #[cfg(target_os = "linux")]
                if let Some(ibus) = ibus {
                    children.push(ibus);
                }
                #[cfg(target_os = "linux")]
                input.discard();
                end(children).await;
                clean_display(&self.root, address.display).await;
                let _ = std::fs::remove_dir_all(&manager_home);
                return Err(error);
            }
        };

        #[cfg(target_os = "linux")]
        let ibus_address = input
            .0
            .as_ref()
            .map(|_| crate::ibus_input::address(address.display));
        #[cfg(not(target_os = "linux"))]
        let ibus_address: Option<String> = None;
        let browser = browser_command(
            &self.settings,
            address.display,
            folder,
            self.browser_proxy,
            ibus_address.as_deref(),
        );
        let (mut browser, browser_pipe) = match start_browser(browser) {
            Ok((child, pipe)) => {
                guard.watch(&child);
                (child, pipe)
            }
            Err(error) => {
                let mut children = vec![x_server, manager];
                #[cfg(target_os = "linux")]
                if let Some(ibus) = ibus {
                    children.push(ibus);
                }
                #[cfg(target_os = "linux")]
                input.discard();
                end(children).await;
                clean_display(&self.root, address.display).await;
                let _ = std::fs::remove_dir_all(&manager_home);
                return Err(error);
            }
        };
        // A browser that starts and quits leaves a desktop with nothing on it;
        // say so instead of serving an empty screen. A browser that maps its
        // first window is served at once, and one that is simply slow is served
        // after a bounded wait: a screenshot waits for the window itself.
        match settle_browser(&display, &mut browser).await {
            Ok(()) => {
                guard.disarm();
                Ok(StartedDesktop {
                    server: x_server,
                    manager,
                    browser,
                    browser_pipe: Some(browser_pipe),
                    #[cfg(target_os = "linux")]
                    ibus,
                    #[cfg(target_os = "linux")]
                    input: input.take(),
                    x_pid,
                })
            }
            Err(error) => {
                let mut children = vec![x_server, manager, browser];
                #[cfg(target_os = "linux")]
                if let Some(ibus) = ibus {
                    children.push(ibus);
                }
                #[cfg(target_os = "linux")]
                input.discard();
                end(children).await;
                clean_display(&self.root, address.display).await;
                let _ = std::fs::remove_dir_all(&manager_home);
                Err(error)
            }
        }
    }
}

/// Returns the message a resize failure carries for the Space to show.
fn resize_message(error: ScreenError) -> String {
    match error {
        ScreenError::Resize(message) | ScreenError::ResizeUncertain(message) => message,
        other => other.to_string(),
    }
}

/// Reads a desktop geometry string as `WIDTHxHEIGHT`.
fn desktop_geometry_pixels(geometry: &str) -> Option<(u16, u16)> {
    let (width, height) = geometry.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

/// Resizes one running X desktop through RandR.
///
/// RandR needs a nonzero physical size, so the millimetre fields keep the
/// usual 96 dpi ratio for the pixel size.
#[cfg(target_os = "linux")]
fn resize_display(display: u16, width: u16, height: u16) -> Result<(), ScreenError> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::ConnectionExt as _;

    let name = format!(":{display}");
    let (connection, screen) = x11rb::connect(Some(&name))
        .map_err(|error| ScreenError::Resize(format!("the X server did not answer: {error}")))?;
    let root = connection.setup().roots[screen].root;
    let mm_width = u32::from(width) * 254 / 960;
    let mm_height = u32::from(height) * 254 / 960;
    connection
        .randr_set_screen_size(root, width, height, mm_width, mm_height)
        .map_err(|error| ScreenError::Resize(format!("the X server refused it: {error}")))?
        .check()
        .map_err(|error| ScreenError::Resize(format!("the X server refused it: {error}")))?;
    Ok(())
}

/// A platform without RandR cannot resize a running Hosted desktop.
#[cfg(not(target_os = "linux"))]
fn resize_display(_display: u16, _width: u16, _height: u16) -> Result<(), ScreenError> {
    Err(ScreenError::Resize(
        "this platform cannot resize a Hosted desktop".to_owned(),
    ))
}

/// Waits briefly for a started browser to stay up and show its window.
///
/// The check returns as soon as a mapped window exists, which is what keeps a
/// viewer from being handed an empty screen. A machine with no X server (a unit
/// test's stand-in scripts) confirms the browser is still running instead.
async fn settle_browser(display: &str, browser: &mut Child) -> Result<(), ScreenError> {
    let started = std::time::Instant::now();
    // One X11 connection answers every look: the wait polls every 20ms, and a
    // fresh connection per look would open up to thirty of them.
    let probe = crate::screen_driver::MappedWindowProbe::open(display);
    let mut unreachable_since: Option<std::time::Instant> = None;
    loop {
        match browser.try_wait() {
            Ok(Some(status)) => {
                return Err(ScreenError::Starting(format!(
                    "the browser exited at once ({status})"
                )));
            }
            Ok(None) => {}
            Err(error) => {
                return Err(ScreenError::Starting(format!(
                    "the browser could not be watched: {error}"
                )));
            }
        }
        // `Some(mapped)` means the display answered; `None` means this Computer
        // could not reach it (a unit test's stand-in desktop), where a short
        // confirmation of the browser's liveness replaces the window check.
        let mapped = match &probe {
            Ok(probe) => probe.check().ok(),
            Err(_) => None,
        };
        match mapped {
            Some(true) => return Ok(()),
            Some(false) => unreachable_since = None,
            // Real X servers answer here within milliseconds, so this only
            // bounds a machine whose display never became reachable.
            None => {
                let since = *unreachable_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= BROWSER_LIVENESS {
                    return Ok(());
                }
            }
        }
        if started.elapsed() >= BROWSER_WINDOW_LIMIT {
            return Ok(());
        }
        tokio::time::sleep(BROWSER_POLL).await;
    }
}

/// Owns the process groups one start has spawned so far.
///
/// A start future may be dropped while it waits for its X server (a channel
/// that ends during a cold start). Dropping this guard kills every group the
/// start had already begun, so an abandoned start owns nothing.
struct StartGuard {
    pids: Vec<u32>,
    manager_home: Option<PathBuf>,
    armed: bool,
}

impl StartGuard {
    fn new() -> Self {
        Self {
            pids: Vec::new(),
            manager_home: None,
            armed: true,
        }
    }

    fn for_display(manager_home: PathBuf) -> Self {
        Self {
            pids: Vec::new(),
            manager_home: Some(manager_home),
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
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for pid in &self.pids {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(*pid as i32), libc::SIGKILL);
            }
            #[cfg(not(unix))]
            let _ = pid;
        }
        if let Some(manager_home) = &self.manager_home {
            let _ = std::fs::remove_dir_all(manager_home);
        }
    }
}

/// Owns a removed desktop's process groups until its teardown has finished.
///
/// `stop` takes the desktop out of the table before it awaits the graceful
/// shutdown, so a cancelled caller (an eviction dropped inside a screen action)
/// would otherwise drop the child handles and leave Xvnc, openbox, Chromium,
/// and the input method running outside both the table and the capacity bound.
/// An armed guard kills the desktop's groups synchronously when it is dropped;
/// a completed teardown
/// disarms it first.
struct StopGuard {
    pids: Vec<u32>,
    manager_home: Option<PathBuf>,
    armed: bool,
}

impl StopGuard {
    /// Copies the process groups of one stopped desktop's programs.
    fn watch(desktop: &Desktop, manager_home: PathBuf) -> Self {
        let mut pids: Vec<u32> = [&desktop.server, &desktop.manager]
            .into_iter()
            .filter_map(Child::id)
            .collect();
        if let Some(browser) = desktop.browser.as_ref().and_then(Child::id) {
            pids.push(browser);
        }
        #[cfg(target_os = "linux")]
        if let Some(ibus) = desktop.ibus.as_ref().and_then(Child::id) {
            pids.push(ibus);
        }
        Self {
            pids,
            manager_home: Some(manager_home),
            armed: true,
        }
    }

    /// The graceful teardown finished: the groups are already gone.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StopGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for pid in &self.pids {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(*pid as i32), libc::SIGKILL);
            }
            #[cfg(not(unix))]
            let _ = pid;
        }
        if let Some(manager_home) = &self.manager_home {
            let _ = std::fs::remove_dir_all(manager_home);
        }
    }
}

/// Starts one program in its own process group.
/// Builds the window manager of one desktop.
///
/// Openbox keeps its session and configuration under `HOME`. A worker's real
/// home is read-only or absent, and a manager that cannot initialize does not
/// map the browser window, so each desktop gets a scratch home of its own.
fn manager_command(root: &Path, settings: &DesktopSettings, display: &str, number: u16) -> Command {
    let manager_home = manager_home_path(root, number);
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
///
/// `proxy` is true only for a Worker container desktop; a Local Computer's
/// browser keeps its existing fixed environment and never receives the
/// daemon's proxy environment. `ibus_address` is set only when the desktop's
/// private engine registered.
fn browser_command(
    settings: &DesktopSettings,
    display: u16,
    folder: &Path,
    proxy: bool,
    ibus_address: Option<&str>,
) -> Command {
    browser_command_with_env(settings, display, folder, proxy, ibus_address, |name| {
        std::env::var_os(name)
    })
}

fn browser_command_with_env(
    settings: &DesktopSettings,
    display: u16,
    folder: &Path,
    proxy: bool,
    ibus_address: Option<&str>,
    mut get_env: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Command {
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
        .env("DISPLAY", format!(":{display}"))
        .env("HOME", folder)
        // The browser formats and renders text through the container locale,
        // so it keeps the Worker image's `LANG`; nothing else of the Worker
        // process reaches a desktop program.
        .env(
            "LANG",
            get_env("LANG")
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| std::ffi::OsString::from(DESKTOP_LANG)),
        );
    if proxy {
        // Under the `saas-egress-proxy` hardening a containerized Worker has no
        // direct internet egress, so Chromium needs the same proxy environment
        // the Supervisor injects into the Worker container. Only non-empty
        // standard proxy variables follow; no other Worker process variable
        // does.
        for name in BROWSER_PROXY_ENV {
            if let Some(value) = get_env(name).filter(|value| !value.is_empty()) {
                browser.env(name, value);
            }
        }
    }
    browser
        // Debian's chromium wrapper reorders unknown flags and their separate
        // values, so the profile must be one argument.
        .arg(format!("--user-data-dir={}", profile.display()))
        // Chromium's DevTools protocol travels over inherited anonymous pipes
        // (fd 3/4), never a loopback TCP port: another process in the Worker
        // container cannot race the port or intercept a Vault secret fill.
        .arg("--remote-debugging-pipe")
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
    // Chromium's GTK IBus module connects to the private engine directly and
    // receives its CommitText signals; the daemon does not need an XIM server.
    // Only this browser gets the IBus environment: a legacy XIM client started
    // by the Bot keeps its own environment and the bounded XTest fallback.
    if let Some(address) = ibus_address {
        browser.envs([
            ("IBUS_ADDRESS", address),
            ("GTK_IM_MODULE", "ibus"),
            ("QT_IM_MODULE", "ibus"),
            ("IBUS_ENABLE_SYNC_MODE", "1"),
        ]);
    }
    browser
}

#[cfg(target_os = "linux")]
fn prepare_ibus_directory(display: u16) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt as _;
    use std::os::unix::fs::PermissionsExt as _;

    let socket = crate::ibus_input::bus_path(display);
    let directory = socket
        .parent()
        .ok_or_else(|| std::io::Error::other("the input-method socket has no directory"))?
        .to_path_buf();
    // A display the allocator returned is free of its X server. A private
    // directory left by a crashed desktop is therefore stale, and removing it
    // keeps a new daemon from binding a socket beside an old engine.
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    for name in ["home", "config", "cache", "data", "run"] {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(directory.join(name))?;
    }
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    Ok(directory)
}

#[cfg(target_os = "linux")]
fn ibus_command(program: &str, display: u16, directory: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", DESKTOP_PATH)
        .env("HOME", directory.join("home"))
        .env("XDG_CONFIG_HOME", directory.join("config"))
        .env("XDG_CACHE_HOME", directory.join("cache"))
        .env("XDG_DATA_HOME", directory.join("data"))
        .env("XDG_RUNTIME_DIR", directory.join("run"))
        .env("DISPLAY", format!(":{display}"))
        .env("LANG", DESKTOP_LANG)
        .arg(format!("--address={}", crate::ibus_input::address(display)))
        .args([
            "--cache=none",
            "--panel=disable",
            "--config=disable",
            "--emoji-extension=disable",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// A started input method that has not yet been attached to a desktop.
///
/// Dropping it before `into_parts` cleans the daemon, its engine and the
/// private directory; a cancelled caller can therefore never orphan them.
#[cfg(target_os = "linux")]
struct StartedInputMethod {
    child: Option<Child>,
    input: Option<Arc<crate::ibus_input::IbusInput>>,
    directory: PathBuf,
}

#[cfg(target_os = "linux")]
impl StartedInputMethod {
    fn into_parts(mut self) -> (Child, Arc<crate::ibus_input::IbusInput>) {
        let child = self.child.take().expect("the started daemon is owned");
        let input = self.input.take().expect("the started engine is owned");
        (child, input)
    }
}

#[cfg(target_os = "linux")]
impl Drop for StartedInputMethod {
    fn drop(&mut self) {
        let Some(child) = self.child.take() else {
            return;
        };
        let input = self.input.take();
        let directory = std::mem::take(&mut self.directory);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                end(vec![child]).await;
                let _ = tokio::fs::remove_dir_all(&directory).await;
                discard_input(input);
            });
        } else {
            kill_group(child.id());
            let _ = std::fs::remove_dir_all(&directory);
            discard_input(input);
        }
    }
}

/// Serializes the start and cleanup of each display's private input method.
///
/// A cancelled desktop start can leave its detached engine-start task running;
/// its replacement must not prepare or remove the same directory concurrently.
#[cfg(target_os = "linux")]
fn input_display_lock(display: u16) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<u16, Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut locks = LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(
        locks
            .entry(display)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

#[cfg(target_os = "linux")]
async fn start_input_method(
    settings: &DesktopSettings,
    display: u16,
) -> (Option<Child>, Option<Arc<crate::ibus_input::IbusInput>>) {
    let Some(program) = settings.ibus.clone() else {
        return (None, None);
    };
    let (sender, receiver) = tokio::sync::oneshot::channel::<Result<StartedInputMethod, ()>>();
    // The detached task owns the child until the caller receives it. If the
    // caller is cancelled, dropping the result cleans up instead of leaking
    // the daemon; keeping the blocking engine start here also means the
    // caller never waits while holding the desktop-table lock.
    tokio::spawn(async move {
        let mut sender = sender;
        // The lock stays with the task until the daemon and its directory are
        // gone, or it moves into the engine when the caller receives it. A
        // caller that goes away while the task waits for the lock leaves
        // nothing to clean up.
        let guard = tokio::select! {
            biased;
            guard = input_display_lock(display).lock_owned() => guard,
            () = sender.closed() => return,
        };
        if sender.is_closed() {
            return;
        }
        let Ok(directory) = prepare_ibus_directory(display) else {
            let _ = sender.send(Err(()));
            return;
        };
        let Ok(child) = start(
            ibus_command(&program, display, &directory),
            "the input method",
        ) else {
            let _ = tokio::fs::remove_dir_all(&directory).await;
            let _ = sender.send(Err(()));
            return;
        };
        let cancel = crate::ibus_input::StartCancel::new();
        let start_cancel = cancel.clone();
        let mut start_task = tokio::task::spawn_blocking(move || {
            crate::ibus_input::IbusInput::start(display, start_cancel)
        });
        let started = tokio::select! {
            biased;
            result = &mut start_task => result,
            () = sender.closed() => {
                cancel.cancel();
                start_task.await
            }
        };
        match started {
            Ok(Ok(mut input)) => {
                input.hold_display_lock(guard);
                let owned = StartedInputMethod {
                    child: Some(child),
                    input: Some(Arc::new(input)),
                    directory,
                };
                if let Err(error) = sender.send(Ok(owned)) {
                    // The caller was cancelled while waiting for the channel;
                    // clean up before releasing the display lock.
                    let mut owned = error.expect("a failed send carries the started input method");
                    let child = owned.child.take();
                    let input = owned.input.take();
                    let directory = std::mem::take(&mut owned.directory);
                    if let Some(child) = child {
                        end(vec![child]).await;
                    }
                    let _ = tokio::fs::remove_dir_all(&directory).await;
                    discard_input(input);
                }
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    error = %error,
                    "the private IBus engine did not start; using the XTest input fallback"
                );
                end(vec![child]).await;
                let _ = tokio::fs::remove_dir_all(&directory).await;
                let _ = sender.send(Err(()));
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "the private IBus engine task did not finish; using the XTest input fallback"
                );
                end(vec![child]).await;
                let _ = tokio::fs::remove_dir_all(&directory).await;
                let _ = sender.send(Err(()));
            }
        }
    });
    match receiver.await {
        Ok(Ok(owned)) => {
            let (child, input) = owned.into_parts();
            (Some(child), Some(input))
        }
        _ => (None, None),
    }
}

/// Spawns a browser whose DevTools protocol pipe is inherited on fd 3 and 4.
///
/// The child ends stay open until the spawn succeeds, then the parent drops
/// its copies so Chromium sees EOF on a closed pipe exactly when the daemon
/// drops its ends.
fn start_browser(
    mut command: Command,
) -> Result<(Child, crate::browser::BrowserPipes), ScreenError> {
    let mut pipes =
        crate::browser::BrowserPipes::configure(&mut command).map_err(ScreenError::Starting)?;
    let child = start(command, "the browser")?;
    pipes.release_child();
    Ok((child, pipes))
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

/// Waits until a desktop's VNC server answers.
///
/// The wait starts early and backs off: Xvnc answers in milliseconds, so a
/// fine-grained first look serves the screen sooner than a fixed slow poll.
async fn wait_ready(
    address: &ScreenAddress,
    limit: Duration,
    server: &mut Child,
    desktops: &Desktops,
) -> Result<(), ScreenError> {
    let started = std::time::Instant::now();
    let mut wait = READY_POLL_START;
    loop {
        // A server that exited cannot have answered. Polling it here is what
        // makes an occupied display fail instead of serving a desktop this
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
        // The socket answers only when the peer that accepted it is this X
        // server. A display left by an earlier channel answers too, and serving
        // it would show another Bot's screen.
        if let Some(pid) = server.id()
            && desktops.ready(pid, address).await
        {
            return Ok(());
        }
        if started.elapsed() > limit {
            return Err(ScreenError::Starting(format!(
                "it did not answer on {} within {:?}",
                address.vnc_socket.display(),
                limit
            )));
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(READY_POLL_CAP);
    }
}

/// Whether a socket at `address` answers as the process with `pid` does.
///
/// `SO_PEERCRED` (through tokio's `peer_cred`) names the accepting process at
/// connect time in one syscall, which replaces both a `/proc` walk and any
/// trust that a port which answers belongs to the server just started.
#[cfg(unix)]
async fn desktop_ready(pid: u32, address: &ScreenAddress) -> bool {
    let Ok(stream) = tokio::net::UnixStream::connect(&address.vnc_socket).await else {
        return false;
    };
    stream_is_from(pid, &stream)
}

/// A platform without a Hosted desktop has no socket to answer.
#[cfg(windows)]
async fn desktop_ready(_pid: u32, _address: &ScreenAddress) -> bool {
    false
}

/// Whether an open desktop stream was accepted by the process with `pid`.
#[cfg(unix)]
fn stream_is_from(pid: u32, stream: &tokio::net::UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|cred| cred.pid() == Some(pid as i32))
}

/// Whether a display's RFB socket exists on this machine.
///
/// This is an existence check only: the hot path must never connect and drop
/// the socket, which TigerVNC would count as a failed authentication.
#[cfg(unix)]
fn vnc_socket_exists(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt as _;
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
}

/// A platform without a Hosted desktop has no RFB socket.
#[cfg(windows)]
fn vnc_socket_exists(_path: &Path) -> bool {
    false
}

/// Reads one desktop's RFB banner within `limit`.
#[cfg(unix)]
async fn read_rfb_banner(
    stream: &mut tokio::net::UnixStream,
    limit: Duration,
) -> Result<[u8; 12], PreflightFailure> {
    use tokio::io::AsyncReadExt as _;

    let deadline = std::time::Instant::now() + limit;
    let mut banner = [0u8; 12];
    let mut read = 0;
    while read < banner.len() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(PreflightFailure {
                reason: "timeout",
                bytes_read: read,
            });
        }
        match tokio::time::timeout(remaining, stream.read(&mut banner[read..])).await {
            Ok(Ok(0)) => {
                return Err(PreflightFailure {
                    reason: "eof",
                    bytes_read: read,
                });
            }
            Ok(Ok(count)) => read += count,
            Ok(Err(_)) => {
                return Err(PreflightFailure {
                    reason: "io_error",
                    bytes_read: read,
                });
            }
            Err(_) => {
                return Err(PreflightFailure {
                    reason: "timeout",
                    bytes_read: read,
                });
            }
        }
    }
    Ok(banner)
}

/// The files one display number owns on this machine.
struct DisplayFiles {
    /// The X server's lock; its pid names the live server.
    lock: PathBuf,
    /// The X server's own Unix socket, where a platform provides one.
    x11: PathBuf,
    /// This Computer's private RFB socket.
    vnc: PathBuf,
    /// Openbox's per-display scratch `HOME` directory.
    manager_home: PathBuf,
    /// The private IBus daemon's state and socket directory.
    #[cfg(target_os = "linux")]
    ibus: PathBuf,
}

/// Returns the files one display number owns.
fn display_files(root: &Path, display: u16) -> DisplayFiles {
    DisplayFiles {
        lock: PathBuf::from(format!("/tmp/.X{display}-lock")),
        x11: PathBuf::from(format!("/tmp/.X11-unix/X{display}")),
        vnc: vnc_socket_path(display),
        manager_home: manager_home_path(root, display),
        #[cfg(target_os = "linux")]
        ibus: crate::ibus_input::bus_path(display)
            .parent()
            .expect("the IBus socket has a parent directory")
            .to_path_buf(),
    }
}

/// Whether a display's lock file names a process that is still running.
///
/// A lock being written by a starting server is treated as held; a lock whose
/// process is gone is left to Xvnc, which removes stale locks itself.
fn lock_is_held(lock: &Path) -> bool {
    match std::fs::read_to_string(lock) {
        Ok(contents) => match contents.trim().parse::<i32>() {
            Ok(pid) => process_is_alive(pid),
            // A lock that is present but not yet a pid belongs to a server
            // that is still starting: skip the display rather than steal it.
            Err(_) => true,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        // A lock this process cannot read cannot prove the display is free.
        Err(_) => true,
    }
}

/// What connecting to a display's socket proved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SocketProbe {
    /// A server accepted the connection.
    Answers,
    /// The error proves that nothing listens there any more.
    Absent,
    /// The connect failed for a reason that proves nothing; fail closed.
    Unknown,
}

/// Probes one Unix socket without treating an unexplained error as stale.
///
/// Only a missing path or a refused connection proves that no server can be
/// listening; any other error (for example `EAGAIN` or `EIO`) means the display
/// may still be held, so its files must never be removed.
async fn probe_socket(path: &Path) -> SocketProbe {
    #[cfg(unix)]
    {
        match tokio::net::UnixStream::connect(path).await {
            Ok(_) => SocketProbe::Answers,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                SocketProbe::Absent
            }
            Err(_) => SocketProbe::Unknown,
        }
    }
    #[cfg(windows)]
    {
        let _ = path;
        SocketProbe::Absent
    }
}

/// Whether a process id names a live process this machine can see.
#[cfg(unix)]
#[allow(unsafe_code)]
fn process_is_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    // A process owned by another user answers EPERM, which still means it
    // exists.
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// A platform without Unix processes has no live X server to find.
#[cfg(windows)]
fn process_is_alive(_pid: i32) -> bool {
    false
}

/// Claims one display, removing an RFB socket proven to be stale.
///
/// A live lock, an answering X11 or RFB socket, or any unexplained connect
/// failure means the display belongs to somebody else (or cannot be proven
/// free). Only a missing or refused RFB socket is stale; that file would make
/// the next Xvnc fail to bind, so it is removed here.
async fn claim_display(files: &DisplayFiles) -> bool {
    if lock_is_held(&files.lock) {
        return false;
    }
    if probe_socket(&files.x11).await != SocketProbe::Absent {
        return false;
    }
    match probe_socket(&files.vnc).await {
        SocketProbe::Answers | SocketProbe::Unknown => false,
        SocketProbe::Absent => {
            let _ = std::fs::remove_file(&files.vnc);
            true
        }
    }
}

/// Ends a desktop's programs and everything in their process groups.
/// Kills the process group a child led, including members that outlived it.
///
/// `try_wait` reaps the child itself, and its process group id stays valid
/// while another member lives, so a crashed browser's renderers and helpers
/// are still reached.
#[allow(unsafe_code)]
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

/// Kills a process group and waits briefly until every member exits so a
/// replacement browser does not race dying helper processes on the same profile.
#[allow(unsafe_code)]
async fn kill_group_and_wait(pid: Option<u32>, limit: Duration) {
    kill_group(pid);
    #[cfg(unix)]
    if let Some(pgid) = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .filter(|&pid| pid > 0)
    {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            // SAFETY: signal 0 only probes whether any process remains in the
            // killed process group; it delivers no signal.
            let gone = unsafe { libc::kill(-pgid, 0) != 0 }
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            if gone || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    #[cfg(not(unix))]
    let _ = limit;
}

/// Kills one browser's process group, reaps its child, and waits for the rest
/// of the group to exit.
///
/// A running browser still holds its child handle until it is reaped, so the
/// replacement must wait for both the child and the helpers it forked before
/// launching on the shared profile.
async fn kill_browser_and_reap(
    browser: Option<Child>,
    pid: Option<u32>,
    already_exited: bool,
    limit: Duration,
) {
    kill_group(pid);
    if !already_exited && let Some(mut browser) = browser {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            match browser.try_wait() {
                Ok(Some(_)) => break,
                _ if tokio::time::Instant::now() >= deadline => break,
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    }
    kill_group_and_wait(pid, limit).await;
}

#[allow(unsafe_code)]
async fn end(mut children: Vec<Child>) {
    let pgids: Vec<u32> = children.iter().filter_map(Child::id).collect();
    for &pid in &pgids {
        #[cfg(unix)]
        unsafe {
            // The child leads its own process group, so this reaches the
            // windows and helpers it forked.
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = pid;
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
    // Wait for every process-group member (not just the leaders) to exit so
    // dying children cannot recreate scratch files after cleanup removes them.
    for pid in pgids {
        kill_group_and_wait(Some(pid), Duration::from_millis(500)).await;
    }
}

/// Removes the display files a stopped X server left behind.
async fn clean_display(root: &Path, display: u16) {
    clean_display_files(&display_files(root, display)).await;
}

/// Removes one display's files after a stop, but never a live server's.
///
/// A lock naming a live pid, an answering socket, or any connect failure that
/// proves nothing leaves every path alone: deleting a live endpoint would let
/// the next desktop bind a display another server still owns, or unlink the
/// lock it programmed.
async fn clean_display_files(files: &DisplayFiles) {
    if lock_is_held(&files.lock)
        || probe_socket(&files.x11).await != SocketProbe::Absent
        || probe_socket(&files.vnc).await != SocketProbe::Absent
    {
        return;
    }
    for path in [&files.lock, &files.x11, &files.vnc] {
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_dir_all(&files.manager_home);
    #[cfg(target_os = "linux")]
    let _ = std::fs::remove_dir_all(&files.ibus);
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
pub(crate) mod tests {
    #[cfg(unix)]
    use std::sync::Arc;
    use std::time::Duration;

    use super::{DesktopSettings, Desktops, ScreenAddress, ScreenError, one_component};
    #[cfg(unix)]
    use neha::record::ScreenGeometry;

    /// One OS-locked display-number reservation file, released on drop.
    pub(crate) struct DisplayReservation {
        path: std::path::PathBuf,
        #[cfg(unix)]
        _lock: std::fs::File,
        #[cfg(not(unix))]
        lock: Option<std::fs::File>,
    }

    #[cfg(unix)]
    impl Drop for DisplayReservation {
        fn drop(&mut self) {
            // Unlink while holding the flock so a concurrent opener cannot
            // lock this inode and race against our removal.
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[cfg(not(unix))]
    impl Drop for DisplayReservation {
        fn drop(&mut self) {
            drop(self.lock.take());
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// A block of display numbers the host is not using, reserved for one
    /// test until the guard is dropped.
    ///
    /// Two tests in parallel cannot pick the same number: each number is
    /// reserved with an OS-locked file that the kernel releases automatically
    /// if a process crashes. A number a live X server already owns is skipped.
    pub(crate) struct TestDisplays {
        range: std::ops::RangeInclusive<u16>,
        _reservations: Vec<DisplayReservation>,
    }

    impl TestDisplays {
        pub(crate) fn new(width: u16) -> Self {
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

        pub(crate) fn range(&self) -> std::ops::RangeInclusive<u16> {
            self.range.clone()
        }
    }

    /// Reserves one display number, or returns `None` when the host or another
    /// test already holds it.
    fn reserve_display(display: u16) -> Option<DisplayReservation> {
        let files = super::display_files(std::path::Path::new(""), display);
        if super::lock_is_held(&files.lock) || files.x11.exists() || files.vnc.exists() {
            return None;
        }
        reserve_display_name(display)
    }

    /// Claims a display number in the tests' reservation table.
    ///
    /// This is separate from the socket checks so a test that binds the RFB
    /// socket itself can claim the number before binding it; otherwise a
    /// concurrent `TestDisplays` block could pick the same display.
    fn reserve_display_name(display: u16) -> Option<DisplayReservation> {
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;

            let file_meta = file.metadata().ok()?;
            let path_meta = std::fs::metadata(&path).ok()?;
            if file_meta.dev() != path_meta.dev() || file_meta.ino() != path_meta.ino() {
                return None;
            }
            Some(DisplayReservation { path, _lock: file })
        }
        #[cfg(not(unix))]
        {
            Some(DisplayReservation {
                path,
                lock: Some(file),
            })
        }
    }

    /// Pure `DesktopSettings` constructor with no filesystem side effects.
    fn settings_for(program: &str, displays: std::ops::RangeInclusive<u16>) -> DesktopSettings {
        DesktopSettings {
            // Every program of the desktop is one command, so a test needs no X
            // server: the desktop's readiness is the only thing under test.
            server: program.to_owned(),
            window_manager: program.to_owned(),
            browser: program.to_owned(),
            ibus: None,
            geometry: "640x480".to_owned(),
            frame_rate: 5,
            displays,
            ready_limit: Duration::from_millis(300),
            banner_limit: Duration::from_millis(300),
        }
    }

    /// Settings for tests that inspect command construction or reject before
    /// claiming a host display; never touches `/tmp`.
    fn settings(program: &str) -> DesktopSettings {
        settings_for(program, 200..=200)
    }

    #[test]
    fn screen_changes_mark_browser_snapshots_stale() {
        let root = tempfile::tempdir().expect("a temporary root");
        let desktops = Desktops::new(root.path(), settings("x"));
        desktops.invalidate_browser_snapshot("bot-1");
        assert!(
            desktops
                .browser_stale
                .lock()
                .expect("stale lock")
                .contains("bot-1")
        );
        desktops
            .browser_sessions
            .lock()
            .expect("session lock")
            .insert(
                "bot-2".to_owned(),
                std::sync::Arc::new(tokio::sync::Mutex::new(
                    crate::browser::BrowserSession::new(),
                )),
            );
        desktops.invalidate_all_browser_snapshots();
        let stale = desktops.browser_stale.lock().expect("stale lock");
        assert!(stale.contains("bot-1"));
        assert!(stale.contains("bot-2"));
        drop(stale);
        desktops.clear_browser_session("bot-1");
        assert!(
            !desktops
                .browser_stale
                .lock()
                .expect("stale lock")
                .contains("bot-1")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_poisoned_browser_pipe_restarts_only_the_browser_once() {
        let root = tempfile::tempdir().expect("a temporary root");
        let starts = root.path().join("browser-starts");
        // Every desktop program closes the inherited DevTools fds and stays
        // alive: the desktop and browser processes start, but the pipe can
        // never answer a CDP command.
        let script = script(
            root.path(),
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'; exec 3<&- 4>&-; sleep 60",
                starts.display()
            ),
        );
        let displays = TestDisplays::new(2);
        let settings = DesktopSettings {
            server: script.clone(),
            window_manager: script.clone(),
            browser: script,
            displays: displays.range(),
            ready_limit: Duration::from_millis(300),
            ..settings("x")
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let (x_pid, _) = desktops.pids("bot-1").expect("the desktop is running");
        let browser_starts = || {
            std::fs::read_to_string(&starts)
                .unwrap_or_default()
                .lines()
                .filter(|line| line.contains("--remote-debugging-pipe"))
                .count()
        };
        assert_eq!(browser_starts(), 1);

        // A closed pipe is a transport error: the session drops its client
        // and knows the browser needs a restart.
        let (commands, server_commands) =
            std::os::unix::net::UnixStream::pair().expect("command pair");
        let (responses, server_responses) =
            std::os::unix::net::UnixStream::pair().expect("response pair");
        drop(server_commands);
        drop(server_responses);
        let mut dead = crate::browser::BrowserSession::new();
        dead.attach(crate::browser::BrowserPipes::from_std(commands, responses))
            .expect("the closed pipe attaches");
        let failed = crate::browser::perform(
            &mut dead,
            "bot-1",
            None,
            root.path(),
            &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
        )
        .await;
        assert!(failed.is_err(), "the closed pipe fails a browser command");
        assert!(
            dead.needs_restart(),
            "a transport error poisons the session"
        );
        desktops
            .browser_sessions
            .lock()
            .expect("session lock")
            .insert("bot-1".to_owned(), Arc::new(tokio::sync::Mutex::new(dead)));

        let restarted = desktops
            .perform_browser(
                "bot-1",
                None,
                &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
            )
            .await
            .expect_err("the replacement browser's closed pipe cannot answer either");
        assert!(
            restarted.contains("browser tools are unavailable"),
            "{restarted}"
        );
        assert_eq!(
            browser_starts(),
            2,
            "perform_browser restarted only the browser once"
        );
        assert_eq!(
            desktops.pids("bot-1").expect("the desktop is running").0,
            x_pid,
            "the X server and its viewers stay up while the browser is replaced"
        );
        let session = Arc::clone(
            desktops
                .browser_sessions
                .lock()
                .expect("session lock")
                .get("bot-1")
                .expect("the restarted browser has a session"),
        );
        assert!(
            session.lock().await.needs_restart(),
            "the replacement pipe's transport error also marks it for restart"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_poisoned_browser_pipe_falls_back_to_a_desktop_rebuild() {
        let root = tempfile::tempdir().expect("a temporary root");
        let starts = root.path().join("browser-starts");
        let browser = script(
            root.path(),
            &format!(
                "printf '%s\\n' \"$*\" >> '{starts}'\nexec 3<&- 4>&-\nsleep 60",
                starts = starts.display(),
            ),
        );
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(2);
        let settings = DesktopSettings {
            server: idle.clone(),
            window_manager: idle.clone(),
            browser,
            displays: displays.range(),
            ready_limit: Duration::from_millis(300),
            ..settings("x")
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let (x_pid, _) = desktops.pids("bot-1").expect("the desktop is running");
        // Remove the desktop so the browser-only restart has nothing to
        // replace, forcing the full-desktop fallback.
        desktops.stop("bot-1").await;
        let (commands, server_commands) =
            std::os::unix::net::UnixStream::pair().expect("command pair");
        let (responses, server_responses) =
            std::os::unix::net::UnixStream::pair().expect("response pair");
        drop(server_commands);
        drop(server_responses);
        let mut dead = crate::browser::BrowserSession::new();
        dead.attach(crate::browser::BrowserPipes::from_std(commands, responses))
            .expect("the closed pipe attaches");
        let failed = crate::browser::perform(
            &mut dead,
            "bot-1",
            None,
            root.path(),
            &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
        )
        .await;
        assert!(failed.is_err());
        desktops
            .browser_sessions
            .lock()
            .expect("session lock")
            .insert("bot-1".to_owned(), Arc::new(tokio::sync::Mutex::new(dead)));

        let restarted = desktops
            .perform_browser(
                "bot-1",
                None,
                &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
            )
            .await
            .expect_err("the replacement browser's closed pipe cannot answer either");
        assert!(
            restarted.contains("browser tools are unavailable"),
            "{restarted}"
        );
        assert_eq!(
            std::fs::read_to_string(&starts)
                .expect("the browser starts")
                .lines()
                .filter(|line| line.contains("--remote-debugging-pipe"))
                .count(),
            2,
            "one failed browser-only restart falls back to one desktop rebuild"
        );
        assert_ne!(
            desktops.pids("bot-1").expect("the desktop is running").0,
            x_pid,
            "the fallback replaces the whole desktop"
        );
        desktops.stop("bot-1").await;
    }

    #[test]
    fn the_browser_keeps_its_profile_in_the_bot_folder() {
        let folder = std::path::Path::new("/workspace/bot-1");
        let command = super::browser_command(&settings("x"), 90, folder, false, None);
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
    fn the_browser_uses_the_anonymous_devtools_pipe_and_no_tcp_port() {
        let folder = std::path::Path::new("/workspace/bot-1");
        for display in [10u16, 23, 90, 99] {
            let command = super::browser_command(&settings("x"), display, folder, false, None);
            let args: Vec<String> = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert!(
                args.iter().any(|arg| arg == "--remote-debugging-pipe"),
                "display {display} must use the inherited DevTools pipe: {args:?}"
            );
            assert!(
                args.iter()
                    .all(|arg| !arg.starts_with("--remote-debugging-port")
                        && !arg.starts_with("--remote-debugging-address")),
                "no loopback CDP listener may be opened: {args:?}"
            );
            assert!(
                !args.iter().any(|arg| arg.contains("0.0.0.0")),
                "CDP must never bind a container-wide address: {args:?}"
            );
        }
    }

    #[test]
    fn a_browser_repair_uses_the_same_pipe_command() {
        let folder = std::path::Path::new("/workspace/bot-1");
        let first = super::browser_command(&settings("x"), 42, folder, true, None);
        let repaired = super::browser_command(&settings("x"), 42, folder, true, None);
        let arguments = |command: &tokio::process::Command| -> Vec<String> {
            command
                .as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(arguments(&first), arguments(&repaired));
        assert!(arguments(&repaired).contains(&"--remote-debugging-pipe".to_owned()));
    }

    /// The browser reaches the private engine through its GTK IBus module;
    /// only this command gets the IBus environment, so a legacy XIM client
    /// started elsewhere keeps the bounded XTest path.
    #[test]
    fn the_browser_uses_the_private_ibus() {
        let command = super::browser_command(
            &settings("x"),
            90,
            std::path::Path::new("/workspace/bot-1"),
            false,
            Some("unix:path=/tmp/neha-ibus-90/bus.sock"),
        );
        let environment = |name: &str| {
            command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == std::ffi::OsStr::new(name))
                .and_then(|(_, value)| value)
                .map(std::ffi::OsStr::to_os_string)
        };
        assert_eq!(
            environment("IBUS_ADDRESS"),
            Some("unix:path=/tmp/neha-ibus-90/bus.sock".into())
        );
        assert_eq!(environment("GTK_IM_MODULE"), Some("ibus".into()));
        assert_eq!(environment("QT_IM_MODULE"), Some("ibus".into()));
        assert_eq!(environment("IBUS_ENABLE_SYNC_MODE"), Some("1".into()));
        assert_eq!(environment("XMODIFIERS"), None);
    }

    /// The browser formats and renders text through the container locale, so
    /// it keeps the Worker image's `LANG` instead of starting with none.
    #[cfg(unix)]
    #[test]
    fn the_browser_keeps_the_worker_locale() {
        fn language(command: &tokio::process::Command) -> Option<std::ffi::OsString> {
            command
                .as_std()
                .get_envs()
                .find(|(name, _)| *name == std::ffi::OsStr::new("LANG"))
                .and_then(|(_, value)| value)
                .map(std::ffi::OsStr::to_os_string)
        }

        let command = super::browser_command_with_env(
            &settings("x"),
            90,
            std::path::Path::new("/workspace/bot-1"),
            true,
            None,
            |key| (key == "LANG").then(|| std::ffi::OsString::from("de_DE.UTF-8")),
        );
        assert_eq!(
            language(&command),
            Some(std::ffi::OsString::from("de_DE.UTF-8")),
            "the browser keeps the Worker process locale"
        );

        let command = super::browser_command_with_env(
            &settings("x"),
            90,
            std::path::Path::new("/workspace/bot-1"),
            true,
            None,
            |_| None,
        );
        assert_eq!(
            language(&command),
            Some(std::ffi::OsString::from("C.UTF-8")),
            "a Worker without LANG still gets a UTF-8 locale"
        );
    }

    /// A Worker container's Chromium reaches the internet through the Worker
    /// egress proxy and inherits the six standard proxy variables. A Local
    /// Computer's desktop never inherits them from the daemon environment.
    #[cfg(unix)]
    #[test]
    fn the_browser_passes_the_worker_proxy_environment_only_for_a_worker_desktop() {
        const PROXIES: [(&str, &str); 6] = [
            (
                "HTTP_PROXY",
                "http://neha-egress.neha-egress.svc.cluster.local:3128",
            ),
            (
                "HTTPS_PROXY",
                "http://neha-egress.neha-egress.svc.cluster.local:3128",
            ),
            (
                "http_proxy",
                "http://neha-egress.neha-egress.svc.cluster.local:3128",
            ),
            (
                "https_proxy",
                "http://neha-egress.neha-egress.svc.cluster.local:3128",
            ),
            (
                "NO_PROXY",
                "localhost,127.0.0.1,::1,neha-space.neha-system.svc.cluster.local",
            ),
            (
                "no_proxy",
                "localhost,127.0.0.1,::1,neha-space.neha-system.svc.cluster.local",
            ),
        ];
        const SECRET: &str = "NEHA_MASTER_KEY_SCREEN_TEST";
        const HOST_ONLY: &str = "HTTPS_PROXY_SCREEN_TEST";
        let mut env_map = std::collections::HashMap::new();
        for (key, value) in PROXIES {
            env_map.insert(key, value);
        }
        env_map.insert(SECRET, "daemon-master-secret");
        env_map.insert(HOST_ONLY, "http://127.0.0.1:7890");
        let command = super::browser_command_with_env(
            &settings("x"),
            90,
            std::path::Path::new("/workspace/bot-1"),
            true,
            None,
            |key| env_map.get(key).map(std::ffi::OsString::from),
        );
        let environment: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> = command
            .as_std()
            .get_envs()
            .map(|(name, value)| {
                (
                    name.to_os_string(),
                    value.map(std::ffi::OsStr::to_os_string),
                )
            })
            .collect();
        let value_of = |name: &str| {
            environment
                .iter()
                .find(|(key, _)| key == std::ffi::OsStr::new(name))
                .and_then(|(_, value)| value.as_deref())
        };
        for (key, value) in PROXIES {
            assert_eq!(
                value_of(key),
                Some(std::ffi::OsStr::new(value)),
                "{key} must reach Chromium"
            );
        }
        let expected: std::collections::BTreeSet<&str> = std::iter::once("PATH")
            .chain(["DISPLAY", "HOME", "LANG"])
            .chain(PROXIES.iter().map(|(key, _)| *key))
            .collect();
        let actual: std::collections::BTreeSet<String> = environment
            .iter()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            actual,
            expected.iter().map(|key| (*key).to_owned()).collect(),
            "only the desktop environment and the proxy variables reach Chromium"
        );
        for (key, _) in &environment {
            assert!(
                !key.to_string_lossy().starts_with("NEHA_"),
                "{key:?} leaked a Worker process variable into Chromium"
            );
        }
        assert_eq!(value_of(SECRET), None, "a daemon credential must not leak");
        assert_eq!(
            value_of(HOST_ONLY),
            None,
            "a non-proxy Worker variable must not leak"
        );

        // A Local Computer's browser keeps its fixed environment even when the
        // daemon process carries proxy variables.
        let local = super::browser_command_with_env(
            &settings("x"),
            90,
            std::path::Path::new("/workspace/bot-1"),
            false,
            None,
            |key| env_map.get(key).map(std::ffi::OsString::from),
        );
        let local_environment: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> = local
            .as_std()
            .get_envs()
            .map(|(name, value)| {
                (
                    name.to_os_string(),
                    value.map(std::ffi::OsStr::to_os_string),
                )
            })
            .collect();
        let local_value = |name: &str| {
            local_environment
                .iter()
                .find(|(key, _)| key == std::ffi::OsStr::new(name))
                .and_then(|(_, value)| value.as_deref())
        };
        for (key, _) in PROXIES {
            assert_eq!(
                local_value(key),
                None,
                "a Local Computer's browser must not inherit {key}"
            );
        }
        let local_expected: std::collections::BTreeSet<&str> =
            ["PATH", "DISPLAY", "HOME", "LANG"].into_iter().collect();
        let local_actual: std::collections::BTreeSet<String> = local_environment
            .iter()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            local_actual,
            local_expected.iter().map(|key| (*key).to_owned()).collect(),
            "a Local Computer's browser must not inherit any Worker proxy variable"
        );
        assert_eq!(
            local_value(SECRET),
            None,
            "a daemon credential must not leak"
        );
        assert_eq!(
            local_value(HOST_ONLY),
            None,
            "a non-proxy Worker variable must not leak"
        );

        // An empty proxy variable is not a configured proxy.
        env_map.insert("HTTP_PROXY", "");
        let command = super::browser_command_with_env(
            &settings("x"),
            90,
            std::path::Path::new("/workspace/bot-1"),
            true,
            None,
            |key| env_map.get(key).map(std::ffi::OsString::from),
        );
        assert_eq!(
            command
                .as_std()
                .get_envs()
                .find(|(name, _)| *name == std::ffi::OsStr::new("HTTP_PROXY"))
                .and_then(|(_, value)| value),
            None,
            "an empty HTTP_PROXY must not be passed to Chromium"
        );
    }

    #[test]
    fn only_a_worker_desktop_asks_for_the_browser_proxy() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let local = Desktops::new(root.path(), settings("x"));
        assert!(
            !local.browser_proxy,
            "a Local Computer's desktops never inherit the Worker proxy"
        );
        assert!(
            local.with_browser_proxy(true).browser_proxy,
            "a Worker channel enables the browser proxy environment"
        );
    }

    #[test]
    fn a_new_browser_drops_the_stale_profile_lock() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let profile = root.path().join(".browser");
        std::fs::create_dir_all(&profile).expect("the profile folder");
        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            std::fs::write(profile.join(name), b"stale").expect("a stale lock");
        }

        let _ = super::browser_command(&settings("x"), 90, root.path(), false, None);

        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            assert!(
                !profile.join(name).exists(),
                "the stale lock is gone before the browser starts"
            );
        }
    }

    /// Writes an executable test script inside `directory` (the test's own
    /// `TempDir`) so it is always removed when the test exits or unwinds.
    #[cfg(unix)]
    fn script(directory: &std::path::Path, body: &str) -> String {
        // Every script gets its own file, and it appears whole: two calls must
        // never share a path, and a spawn must never see one mid-write.
        let id = neha::id::Id::new();
        let path = directory.join(format!(".test-script-{id}.sh"));
        let partial = path.with_extension("writing");
        std::fs::write(&partial, format!("#!/bin/sh\n{body}\n")).expect("the script is written");
        std::fs::rename(&partial, &path).expect("the script is placed");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("the script is executable");
        path.to_string_lossy().into_owned()
    }

    /// Returns a script that records one start and stays up.
    #[cfg(unix)]
    fn mark_and_sleep(directory: &std::path::Path, starts: &std::path::Path) -> String {
        script(
            directory,
            &format!("echo start >> {}; sleep 60", starts.display()),
        )
    }

    /// Builds a desktop table entry whose socket the test process serves.
    #[cfg(unix)]
    fn fake_desktop(address: ScreenAddress, x_pid: u32) -> super::Desktop {
        super::Desktop {
            address,
            server: sleeper(),
            manager: sleeper(),
            browser: Some(sleeper()),
            #[cfg(target_os = "linux")]
            ibus: None,
            #[cfg(target_os = "linux")]
            input: None,
            #[cfg(target_os = "linux")]
            input_needs_restart: false,
            x_pid,
            browser_pipe: None,
        }
    }

    /// Returns a script that serves a fake RFB socket for one display.
    ///
    /// The first server instance rejects with TigerVNC's 46-byte blacklist
    /// frame; a later instance (or every instance in `always` mode) sends the
    /// healthy banner followed by a marker the test can read.
    #[cfg(unix)]
    fn fake_vnc_server_script(
        directory: &std::path::Path,
        counter: &std::path::Path,
        mode: &str,
    ) -> String {
        script(
            directory,
            &format!(
                r#"exec python3 -c '
import os, socket, sys
display = sys.argv[1].lstrip(":")
path = "/tmp/neha-vnc-%s.sock" % display
counter = "{}"
try:
    count = int(open(counter).read().strip())
except Exception:
    count = 0
count += 1
open(counter, "w").write(str(count))
try:
    os.unlink(path)
except FileNotFoundError:
    pass
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(path)
s.listen(8)
while True:
    c, _ = s.accept()
    if "{}" == "always" or count == 1:
        c.sendall(b"RFB 003.003\n\x00\x00\x00\x00\x00\x00\x00\x1aToo many security failures")
        c.close()
    else:
        c.sendall(b"RFB 003.008\nREADY")
        try:
            while c.recv(1024):
                pass
        except Exception:
            pass
        c.close()
' "$@""#,
                counter.display(),
                mode
            ),
        )
    }

    /// Binds a listening RFB socket on a display this host is not using.
    ///
    /// The bind is the reservation: a display another test or process already
    /// answers on is skipped, and a stale file is removed only after a connect
    /// proves that no live server answers on it.
    #[cfg(unix)]
    fn listen_on() -> ListeningDisplay {
        for display in 200u16..=60_000 {
            let files = super::display_files(std::path::Path::new(""), display);
            if super::lock_is_held(&files.lock) || files.x11.exists() {
                continue;
            }
            let Some(reservation) = reserve_display_name(display) else {
                continue;
            };
            let address = ScreenAddress::of(display);
            match tokio::net::UnixListener::bind(&address.vnc_socket) {
                Ok(listener) => {
                    return ListeningDisplay {
                        address,
                        listener: Some(listener),
                        _reservation: reservation,
                    };
                }
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    if std::os::unix::net::UnixStream::connect(&address.vnc_socket).is_ok() {
                        continue;
                    }
                    let _ = std::fs::remove_file(&address.vnc_socket);
                    if let Ok(listener) = tokio::net::UnixListener::bind(&address.vnc_socket) {
                        return ListeningDisplay {
                            address,
                            listener: Some(listener),
                            _reservation: reservation,
                        };
                    }
                }
                Err(_) => {}
            }
        }
        panic!("the host has no free display number to listen on");
    }

    /// A listening RFB socket plus the display reservation that keeps other
    /// tests off its number.
    #[cfg(unix)]
    struct ListeningDisplay {
        address: ScreenAddress,
        listener: Option<tokio::net::UnixListener>,
        _reservation: DisplayReservation,
    }

    #[cfg(unix)]
    impl Drop for ListeningDisplay {
        fn drop(&mut self) {
            drop(self.listener.take());
            let _ = std::fs::remove_file(&self.address.vnc_socket);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_server_that_accepted_the_socket_is_trusted() {
        // The kernel's peer credentials name the process that accepted the
        // connection, so a socket someone else answers on is never trusted.
        // The socket lives in this test's own directory, so the test cannot
        // unlink a live endpoint on the machine.
        let directory = tempfile::tempdir().expect("a temporary folder");
        let address = ScreenAddress {
            display: 48,
            vnc_socket: directory.path().join("vnc.sock"),
        };
        let _listener = tokio::net::UnixListener::bind(&address.vnc_socket).expect("a test socket");
        assert!(super::desktop_ready(std::process::id(), &address).await);
        assert!(!super::desktop_ready(std::process::id() + 1, &address).await);
        drop(_listener);
        std::fs::remove_file(&address.vnc_socket).expect("the test socket is removed");
        assert!(
            !super::desktop_ready(std::process::id(), &address).await,
            "a socket no server answers on is never ready"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_x_server_disables_the_vnc_blacklist() {
        let root = tempfile::tempdir().expect("a temporary root");
        let args_file = root.path().join("server-args");
        let recording = script(
            root.path(),
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'; sleep 60",
                args_file.display()
            ),
        );
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(1);
        let settings = DesktopSettings {
            server: recording,
            ..settings_for(&idle, displays.range())
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let args = std::fs::read_to_string(&args_file).expect("the server's arguments");
        assert!(
            args.split_whitespace().any(|arg| arg == "-UseBlacklist=0"),
            "Xvnc must disable its peer blacklist: {args}"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cached_desktop_is_checked_without_connecting_and_attach_opens_one_stream() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let root = tempfile::tempdir().expect("a temporary root");
        let socket = root.path().join("vnc.sock");
        let listener = tokio::net::UnixListener::bind(&socket).expect("a test socket");
        let address = ScreenAddress {
            display: 65_000,
            vnc_socket: socket.clone(),
        };
        let desktops = Desktops::new(root.path(), settings("x"));
        desktops.inner.lock().expect("the desktop table").insert(
            "bot-1".to_owned(),
            fake_desktop(address.clone(), std::process::id()),
        );

        // The hot path checks process and socket existence without touching
        // the VNC endpoint.
        assert_eq!(
            desktops
                .display("bot-1")
                .await
                .expect("the cached desktop is healthy"),
            65_000
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err(),
            "the cached check must not connect to the VNC socket"
        );

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("attach connects once");
            stream
                .write_all(b"RFB 003.008\nAFTER")
                .await
                .expect("the banner and marker are written");
            let mut byte = [0u8; 1];
            let _ = stream.read(&mut byte).await;
        });
        let (attached, mut stream) = desktops.attach("bot-1").await.expect("attach succeeds");
        assert_eq!(attached, address);
        let mut bytes = [0u8; 17];
        stream
            .read_exact(&mut bytes)
            .await
            .expect("the banner is replayed before the rest of the stream");
        assert_eq!(&bytes[..12], b"RFB 003.008\n");
        assert_eq!(&bytes[12..], b"AFTER");
        drop(stream);
        server.await.expect("the test server finishes");
        desktops.stop("bot-1").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn attach_rebuilds_a_rejected_desktop_once_and_succeeds() {
        use tracing_subscriber::layer::SubscriberExt as _;

        if !std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            eprintln!("skipped: python3 unavailable");
            return;
        }
        let root = tempfile::tempdir().expect("a temporary root");
        let counter = root.path().join("vnc-starts");
        let server = fake_vnc_server_script(root.path(), &counter, "once");
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(1);
        let settings = DesktopSettings {
            server,
            window_manager: idle.clone(),
            browser: idle.clone(),
            displays: displays.range(),
            ready_limit: Duration::from_secs(5),
            banner_limit: Duration::from_millis(500),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Desktops::new_with_ready(
            root.path(),
            settings,
            Arc::new(|_, address| address.vnc_socket.exists()),
        );
        let log = tempfile::NamedTempFile::new().expect("a log file");
        let subscriber = tracing_subscriber::registry().with(
            json_subscriber::fmt::layer()
                .flatten_event(true)
                .with_writer(log.reopen().expect("the log writer")),
        );
        let guard = tracing::subscriber::set_default(subscriber);

        let (address, mut stream) = desktops
            .attach("bot-1")
            .await
            .expect("the rejected desktop is rebuilt once and succeeds");
        let mut bytes = [0u8; 17];
        tokio::io::AsyncReadExt::read_exact(&mut stream, &mut bytes)
            .await
            .expect("the rebuilt desktop's banner and marker arrive");
        assert_eq!(&bytes[..12], b"RFB 003.008\n");
        assert_eq!(&bytes[12..], b"READY");
        assert!(displays.range().contains(&address.display));
        assert_eq!(
            std::fs::read_to_string(&counter)
                .expect("the server counter")
                .trim(),
            "2",
            "one initial start and exactly one self-heal rebuild"
        );
        drop(guard);
        let records: Vec<serde_json::Value> = std::fs::read_to_string(log.path())
            .expect("the log")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON log line"))
            .collect();
        let rebuilding: Vec<&serde_json::Value> = records
            .iter()
            .filter(|record| record["event"] == "computer.screen.desktop_rebuilding")
            .collect();
        assert_eq!(rebuilding.len(), 1, "{records:?}");
        let event = rebuilding[0];
        assert_eq!(event["level"], "WARN");
        assert_eq!(event["target"], "neha::computer::screen");
        assert_eq!(event["bot_id"], "bot-1");
        assert_eq!(event["display"], serde_json::json!(address.display));
        assert_eq!(event["reason"], "rejected_banner");
        assert_eq!(event["bytes_read"], 12);
        desktops.stop("bot-1").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn attach_fails_after_one_rejected_rebuild_instead_of_looping() {
        if !std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            eprintln!("skipped: python3 unavailable");
            return;
        }
        let root = tempfile::tempdir().expect("a temporary root");
        let counter = root.path().join("vnc-starts");
        let server = fake_vnc_server_script(root.path(), &counter, "always");
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(1);
        let settings = DesktopSettings {
            server,
            window_manager: idle.clone(),
            browser: idle.clone(),
            displays: displays.range(),
            ready_limit: Duration::from_secs(5),
            banner_limit: Duration::from_millis(500),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Desktops::new_with_ready(
            root.path(),
            settings,
            Arc::new(|_, address| address.vnc_socket.exists()),
        );
        let error = desktops
            .attach("bot-1")
            .await
            .expect_err("a rebuilt desktop that still rejects fails");
        assert!(matches!(error, ScreenError::Starting(_)), "{error}");
        assert_eq!(
            std::fs::read_to_string(&counter)
                .expect("the server counter")
                .trim(),
            "2",
            "attach stops after one rebuild instead of looping"
        );
        desktops.stop("bot-1").await;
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
    fn each_desktop_gets_its_own_display_and_socket() {
        assert_eq!(ScreenAddress::of(10).display, 10);
        assert_eq!(
            ScreenAddress::of(10).vnc_socket,
            std::path::PathBuf::from("/tmp/neha-vnc-10.sock")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_desktop_that_never_answers_is_refused_and_leaves_nothing_behind() {
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(1);
        let desktops = Desktops::new(root.path(), settings_for("true", displays.range()));
        let error = desktops.ensure("bot-1").await.expect_err("no X server");
        assert!(matches!(error, ScreenError::Starting(_)), "{error}");
        assert!(desktops.address("bot-1").is_none());
    }

    #[tokio::test]
    async fn a_refused_bot_name_starts_nothing() {
        let root = tempfile::tempdir().expect("a temporary root");
        let desktops = Desktops::new(root.path(), settings("true"));
        let error = desktops.ensure("../escape").await.expect_err("not a name");
        assert!(matches!(error, ScreenError::Bot(_)), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_started_desktop_is_served_and_stops_with_its_bot() {
        let root = tempfile::tempdir().expect("a temporary root");
        // The lifecycle is what is under test; whether a socket answers for the
        // right server is the integration test's business.
        let displays = TestDisplays::new(2);
        let idle = script(root.path(), "sleep 60");
        let settings = settings_for(&idle, displays.range());
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true));
        let served = desktops
            .ensure("bot-1")
            .await
            .unwrap_or_else(|error| panic!("the desktop did not start: {error}"));
        let address = ScreenAddress::of(served.display);
        assert_eq!(served.vnc_socket, address.vnc_socket);
        assert_eq!(desktops.address("bot-1"), Some(served));
        assert_eq!(desktops.running_bots(), ["bot-1".to_owned()]);
        // The Bot's own directory is where its desktop works.
        assert!(root.path().join("bot-1").is_dir());
        desktops.stop("bot-1").await;
        assert!(desktops.address("bot-1").is_none());
        assert!(desktops.running_bots().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_resize_keeps_the_previous_tier_for_the_next_desktop() {
        let root = tempfile::tempdir().expect("a temporary root");
        let starts = root.path().join("starts");
        let recording = script(
            root.path(),
            &format!("printf '%s\\n' \"$*\" >> '{}'; sleep 60", starts.display()),
        );
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(3);
        let settings = DesktopSettings {
            server: recording,
            ..settings_for(&idle, displays.range())
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));

        // The chosen tier is kept for the next desktop even when none runs.
        desktops
            .set_geometry(ScreenGeometry::Hd)
            .await
            .expect("no running desktop is resized");
        desktops.ensure("bot-1").await.expect("the first desktop");
        let first = std::fs::read_to_string(&starts).expect("the server's arguments");
        assert!(
            first.contains("-geometry 1920x1080"),
            "the desktop starts at HD: {first}"
        );

        // A running desktop whose X server cannot be reached reports the
        // failure, and the previous tier stays in force for the next desktop.
        let error = desktops
            .set_geometry(ScreenGeometry::Standard)
            .await
            .expect_err("no X server answers the resize");
        assert!(matches!(error, ScreenError::Resize(_)), "{error}");
        desktops.ensure("bot-2").await.expect("the second desktop");
        let all = std::fs::read_to_string(&starts).expect("the server's arguments");
        assert!(
            all.contains("-geometry 1920x1080") && !all.contains("-geometry 1280x800"),
            "the refused change keeps the previous HD tier: {all}"
        );
        desktops.stop("bot-1").await;
        desktops.stop("bot-2").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_resize_restores_desktops_that_already_moved() {
        let root = tempfile::tempdir().expect("a temporary root");
        let starts = root.path().join("starts");
        let recording = script(
            root.path(),
            &format!("printf '%s\\n' \"$*\" >> '{}'; sleep 60", starts.display()),
        );
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(4);
        let settings = DesktopSettings {
            server: recording,
            ..settings_for(&idle, displays.range())
        };
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let fail_on = std::sync::Arc::new(std::sync::Mutex::new(None));
        let hook_calls = std::sync::Arc::clone(&calls);
        let hook_fail = std::sync::Arc::clone(&fail_on);
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true))
                .with_resize_for_test(move |display, width, height| {
                    hook_calls
                        .lock()
                        .expect("calls lock")
                        .push((display, width, height));
                    if Some(display) == *hook_fail.lock().expect("fail lock")
                        && (width, height) == (1920, 1080)
                    {
                        return Err(ScreenError::Resize(
                            "the second display refused it".to_owned(),
                        ));
                    }
                    Ok(())
                });
        let first = desktops.ensure("bot-1").await.expect("the first desktop");
        let second = desktops.ensure("bot-2").await.expect("the second desktop");
        let mut displays = [first.display, second.display];
        displays.sort_unstable();
        *fail_on.lock().expect("fail lock") = Some(displays[1]);

        let error = desktops
            .set_geometry(ScreenGeometry::Hd)
            .await
            .expect_err("the second display refuses the resize");
        assert!(matches!(error, ScreenError::Resize(_)), "{error}");
        assert_eq!(
            *calls.lock().expect("calls lock"),
            vec![
                (displays[0], 1920, 1080),
                (displays[1], 1920, 1080),
                (displays[0], 640, 480),
            ],
            "the first display moved to HD and was restored to the previous geometry"
        );
        assert_eq!(
            *desktops
                .geometry
                .lock()
                .expect("the desktop geometry lock is not poisoned"),
            "640x480",
            "a failed change leaves the desired tier unchanged"
        );

        // Later desktops start at the restored tier, not at HD.
        desktops.ensure("bot-3").await.expect("the third desktop");
        let all = std::fs::read_to_string(&starts).expect("the server's arguments");
        assert!(
            all.contains("-geometry 640x480") && !all.contains("-geometry 1920x1080"),
            "later desktops keep the previous tier: {all}"
        );
        desktops.stop("bot-1").await;
        desktops.stop("bot-2").await;
        desktops.stop("bot-3").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_resize_whose_rollback_fails_is_reported_as_uncertain() {
        let root = tempfile::tempdir().expect("a temporary root");
        let idle = script(root.path(), "sleep 60");
        let reserved = TestDisplays::new(3);
        let settings = settings_for(&idle, reserved.range());
        let fail_hd = std::sync::Arc::new(std::sync::Mutex::new(None));
        let fail_restore = std::sync::Arc::new(std::sync::Mutex::new(None));
        let hook_hd = std::sync::Arc::clone(&fail_hd);
        let hook_restore = std::sync::Arc::clone(&fail_restore);
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true))
                .with_resize_for_test(move |display, width, height| {
                    if (width, height) == (1920, 1080) {
                        if Some(display) == *hook_hd.lock().expect("fail hd lock") {
                            return Err(ScreenError::Resize(
                                "the second display refused it".to_owned(),
                            ));
                        }
                        return Ok(());
                    }
                    if Some(display) == *hook_restore.lock().expect("fail restore lock") {
                        return Err(ScreenError::Resize("the restore was refused".to_owned()));
                    }
                    Ok(())
                });
        let first = desktops.ensure("bot-1").await.expect("the first desktop");
        let second = desktops.ensure("bot-2").await.expect("the second desktop");
        let mut displays = [first.display, second.display];
        displays.sort_unstable();
        *fail_hd.lock().expect("fail hd lock") = Some(displays[1]);
        *fail_restore.lock().expect("fail restore lock") = Some(displays[0]);

        let error = desktops
            .set_geometry(ScreenGeometry::Hd)
            .await
            .expect_err("the resize and its rollback fail");
        assert!(
            matches!(error, ScreenError::ResizeUncertain(_)),
            "an unrestored display is reported as uncertain: {error}"
        );
        assert_eq!(
            *desktops
                .geometry
                .lock()
                .expect("the desktop geometry lock is not poisoned"),
            "640x480"
        );
        desktops.stop("bot-1").await;
        desktops.stop("bot-2").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_desktop_whose_x_server_gone_is_replaced_for_the_next_viewer() {
        let root = tempfile::tempdir().expect("a temporary root");
        let reserved = TestDisplays::new(2);
        let idle = script(root.path(), "sleep 60");
        let settings = settings_for(&idle, reserved.range());
        let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ready = {
            let probes = Arc::clone(&probes);
            std::sync::Arc::new(move |_: u32, _: &ScreenAddress| {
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

    #[cfg(unix)]
    #[tokio::test]
    async fn a_browser_that_quits_at_once_fails_the_start_instead_of_serving_a_blank_screen() {
        let root = tempfile::tempdir().expect("a temporary root");
        let reserved = TestDisplays::new(2);
        let idle = script(root.path(), "sleep 60");
        let settings = DesktopSettings {
            browser: "false".to_owned(),
            ..settings_for(&idle, reserved.range())
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        let error = desktops
            .ensure("bot-1")
            .await
            .expect_err("a browser that quit is not a desktop");
        assert!(
            matches!(&error, ScreenError::Starting(reason) if reason.contains("at once")),
            "{error}"
        );
        assert!(desktops.address("bot-1").is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_input_method_that_never_answers_is_reaped_and_removed() {
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(2);
        crate::ibus_input::set_next_start_timeout_for_display(
            *displays.range().start(),
            Duration::from_millis(200),
        );
        let ibus_pid_file = root.path().join("ibus.pid");
        let idle = script(root.path(), "sleep 60");
        let ibus = script(
            root.path(),
            &format!("echo $$ > '{}'\nsleep 60", ibus_pid_file.display()),
        );
        let settings = DesktopSettings {
            ibus: Some(ibus),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        let served = desktops
            .ensure("bot-1")
            .await
            .expect("the desktop still serves without an input method");
        assert!(!desktops.input_method_ready("bot-1"));
        let pid = std::fs::read_to_string(&ibus_pid_file)
            .expect("the fake input method records its pid")
            .trim()
            .parse::<u32>()
            .expect("the recorded pid is numeric");
        assert!(
            !process_exists(pid),
            "a failed input-method start is killed and reaped"
        );
        assert!(
            !super::display_files(root.path(), served.display)
                .ibus
                .exists(),
            "the failed input method removes its private directory"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[allow(unsafe_code)]
    async fn a_crashed_input_method_is_restarted_for_the_same_desktop() {
        if std::process::Command::new("ibus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: this machine has no ibus-daemon");
            return;
        }
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(2);
        let idle = script(root.path(), "sleep 60");
        let helper_pid_file = root.path().join("ibus-helper.pid");
        let ibus = script(
            root.path(),
            &format!(
                "sleep 60 &\necho $! > '{}'\nexec ibus-daemon \"$@\"",
                helper_pid_file.display()
            ),
        );
        let settings = DesktopSettings {
            ibus: Some(ibus),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        let served = desktops.ensure("bot-1").await.expect("the desktop starts");
        assert!(desktops.input_method_ready("bot-1"));
        let helper_pid = std::fs::read_to_string(&helper_pid_file)
            .expect("the wrapper records its group helper")
            .trim()
            .parse::<u32>()
            .expect("the helper pid is numeric");
        let first_pid = desktops
            .input_method_pid("bot-1")
            .expect("the input method has a pid");
        unsafe {
            libc::kill(first_pid as i32, libc::SIGKILL);
        }
        wait_until_exited(first_pid);
        let repaired = desktops
            .ensure("bot-1")
            .await
            .expect("the desktop is repaired");
        assert_eq!(repaired, served, "the display and X server stay");
        assert!(
            desktops.input_method_ready("bot-1"),
            "the replacement engine registers"
        );
        let second_pid = desktops
            .input_method_pid("bot-1")
            .expect("the replacement input method has a pid");
        assert_ne!(first_pid, second_pid, "the input method is replaced");
        assert!(
            !process_exists(first_pid),
            "the crashed input method is reaped, not left as a zombie"
        );
        for _ in 0..100 {
            if !process_exists(helper_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_exists(helper_pid),
            "the crashed daemon's group helper is killed after reaping the leader"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_cancelled_start_does_not_race_an_immediate_retry() {
        if std::process::Command::new("ibus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: this machine has no ibus-daemon");
            return;
        }
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(1);
        let count_file = root.path().join("ibus-attempts");
        let pids_file = root.path().join("ibus-pids");
        let idle = script(root.path(), "sleep 60");
        let ibus = script(
            root.path(),
            &format!(
                "count=0\n[ -f '{count}' ] && count=$(cat '{count}')\ncount=$((count + 1))\nprintf '%s\\n' \"$count\" > '{count}'\nprintf '%s\\n' \"$$\" >> '{pids}'\nif [ \"$count\" -eq 1 ]; then sleep 60; else exec ibus-daemon \"$@\"; fi",
                count = count_file.display(),
                pids = pids_file.display()
            ),
        );
        let settings = DesktopSettings {
            ibus: Some(ibus),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Arc::new(Desktops::new_with_ready(
            root.path(),
            settings,
            Arc::new(|_, _| true),
        ));
        let first = tokio::spawn({
            let desktops = Arc::clone(&desktops);
            async move { desktops.ensure("bot-1").await }
        });
        for _ in 0..400 {
            let pids = std::fs::read_to_string(&pids_file).unwrap_or_default();
            if pids.lines().next().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let first_pid = std::fs::read_to_string(&pids_file)
            .expect("the first fake input method records its pid")
            .lines()
            .next()
            .expect("the first pid is recorded")
            .parse::<u32>()
            .expect("the first pid is numeric");
        first.abort();
        let _ = first.await;

        let served = desktops
            .ensure("bot-1")
            .await
            .expect("the immediate retry starts after the cancelled attempt");
        assert!(
            desktops.input_method_ready("bot-1"),
            "the retry's engine survives the old cleanup"
        );
        for _ in 0..100 {
            if !process_exists(first_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_exists(first_pid),
            "the cancelled attempt's daemon is cleaned"
        );
        assert!(
            super::display_files(root.path(), served.display)
                .ibus
                .exists(),
            "the old cleanup does not remove the retry's private directory"
        );
        assert!(
            desktops.input_method_ready("bot-1"),
            "the retry's engine remains registered"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[allow(unsafe_code)]
    async fn a_cancelled_repair_retries_the_input_method() {
        if std::process::Command::new("ibus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: this machine has no ibus-daemon");
            return;
        }
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(1);
        let count_file = root.path().join("ibus-attempts");
        let pids_file = root.path().join("ibus-pids");
        let idle = script(root.path(), "sleep 60");
        let ibus = script(
            root.path(),
            &format!(
                "count=0\n[ -f '{count}' ] && count=$(cat '{count}')\ncount=$((count + 1))\nprintf '%s\\n' \"$count\" > '{count}'\nprintf '%s\\n' \"$$\" >> '{pids}'\nif [ \"$count\" -eq 2 ]; then sleep 60; else exec ibus-daemon \"$@\"; fi",
                count = count_file.display(),
                pids = pids_file.display()
            ),
        );
        let settings = DesktopSettings {
            ibus: Some(ibus),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Arc::new(Desktops::new_with_ready(
            root.path(),
            settings,
            Arc::new(|_, _| true),
        ));
        desktops.ensure("bot-1").await.expect("the desktop starts");
        assert!(desktops.input_method_ready("bot-1"));
        let first_pid = desktops
            .input_method_pid("bot-1")
            .expect("the input method has a pid");
        unsafe {
            libc::kill(first_pid as i32, libc::SIGKILL);
        }
        wait_until_exited(first_pid);
        let repair = tokio::spawn({
            let desktops = Arc::clone(&desktops);
            async move { desktops.ensure("bot-1").await }
        });
        for _ in 0..400 {
            let pids = std::fs::read_to_string(&pids_file).unwrap_or_default();
            if pids.lines().count() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let second_pid = std::fs::read_to_string(&pids_file)
            .expect("the repair records its attempt")
            .lines()
            .nth(1)
            .expect("the repair pid is recorded")
            .parse::<u32>()
            .expect("the repair pid is numeric");
        repair.abort();
        let _ = repair.await;

        let served = desktops
            .ensure("bot-1")
            .await
            .expect("the next ensure retries the repair");
        assert!(
            desktops.input_method_ready("bot-1"),
            "the retried repair registers its engine"
        );
        for _ in 0..100 {
            if !process_exists(second_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_exists(second_pid),
            "the cancelled repair daemon is cleaned"
        );
        assert!(
            super::display_files(root.path(), served.display)
                .ibus
                .exists(),
            "the retried repair keeps its private directory"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[allow(unsafe_code)]
    async fn a_stop_during_repair_replaces_the_desktop_instead_of_returning_it() {
        if std::process::Command::new("ibus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: this machine has no ibus-daemon");
            return;
        }
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(2);
        let count_file = root.path().join("ibus-attempts");
        let pids_file = root.path().join("ibus-pids");
        let idle = script(root.path(), "sleep 60");
        let ibus = script(
            root.path(),
            &format!(
                "count=0\n[ -f '{count}' ] && count=$(cat '{count}')\ncount=$((count + 1))\nprintf '%s\\n' \"$count\" > '{count}'\nprintf '%s\\n' \"$$\" >> '{pids}'\nif [ \"$count\" -eq 2 ]; then sleep 60; else exec ibus-daemon \"$@\"; fi",
                count = count_file.display(),
                pids = pids_file.display()
            ),
        );
        let settings = DesktopSettings {
            ibus: Some(ibus),
            ..settings_for(&idle, displays.range())
        };
        let desktops = Arc::new(Desktops::new_with_ready(
            root.path(),
            settings,
            Arc::new(|_, _| true),
        ));
        let served = desktops.ensure("bot-1").await.expect("the desktop starts");
        assert!(desktops.input_method_ready("bot-1"));
        let first_pid = desktops
            .input_method_pid("bot-1")
            .expect("the input method has a pid");
        unsafe {
            libc::kill(first_pid as i32, libc::SIGKILL);
        }
        wait_until_exited(first_pid);
        // Attempt 2 runs `sleep 60` on the original display; shorten only that
        // stalled repair timeout while attempt 1 and the replacement desktop's
        // real `ibus-daemon` keep the full `START_TIMEOUT`.
        crate::ibus_input::set_next_start_timeout_for_display(
            served.display,
            Duration::from_millis(300),
        );
        let repair = tokio::spawn({
            let desktops = Arc::clone(&desktops);
            async move { desktops.ensure("bot-1").await }
        });
        for _ in 0..400 {
            let pids = std::fs::read_to_string(&pids_file).unwrap_or_default();
            if pids.lines().count() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let second_pid = std::fs::read_to_string(&pids_file)
            .expect("the repair records its attempt")
            .lines()
            .nth(1)
            .expect("the repair pid is recorded")
            .parse::<u32>()
            .expect("the repair pid is numeric");
        desktops.stop("bot-1").await;
        let replacement = repair
            .await
            .expect("the ensure task finishes")
            .expect("the repair falls through to a replacement desktop");
        assert_eq!(
            desktops.address("bot-1"),
            Some(replacement.clone()),
            "a stopped desktop is not returned as still running"
        );
        assert!(
            desktops.input_method_ready("bot-1"),
            "the replacement desktop has its own input method"
        );
        for _ in 0..100 {
            if !process_exists(second_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_exists(second_pid),
            "the abandoned repair daemon is cleaned"
        );
        desktops.stop("bot-1").await;
    }

    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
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

    #[cfg(unix)]
    #[allow(unsafe_code)]
    fn process_exists(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[allow(unsafe_code)]
    async fn a_desktop_whose_browser_quit_starts_a_new_one_on_the_same_display() {
        let root = tempfile::tempdir().expect("a temporary root");
        let reserved = TestDisplays::new(2);
        let starts = root.path().join("starts");
        let idle = script(root.path(), "sleep 60");
        let settings = DesktopSettings {
            browser: mark_and_sleep(root.path(), &starts),
            ..settings_for(&idle, reserved.range())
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

    #[cfg(unix)]
    #[tokio::test]
    async fn attaching_refuses_a_socket_this_computer_cannot_attribute() {
        let root = tempfile::tempdir().expect("a temporary root");
        let reserved = TestDisplays::new(2);
        let idle = script(root.path(), "sleep 60");
        let settings = settings_for(&idle, reserved.range());
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true));
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let address = desktops.address("bot-1").expect("the desktop address");
        // This test process answers on the Bot's socket: the stream is real,
        // but its peer is not the X server this Computer started.
        let stranger =
            tokio::net::UnixListener::bind(&address.vnc_socket).expect("the path is free");
        let error = desktops
            .attach("bot-1")
            .await
            .expect_err("an unverifiable screen is refused");
        assert!(matches!(error, ScreenError::Starting(_)), "{error}");
        drop(stranger);
        // The refused desktop was rebuilt on another display; remove the
        // socket this test bound on the original one before stopping.
        let _ = std::fs::remove_file(&address.vnc_socket);
        desktops.stop("bot-1").await;
        assert!(
            !address.vnc_socket.exists(),
            "the refused stream's test socket is cleaned up"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn two_viewers_of_one_bot_start_one_desktop() {
        let root = tempfile::tempdir().expect("a temporary root");
        let reserved = TestDisplays::new(2);
        // Every start appends a line, so a second desktop for the same Bot
        // would show up here.
        let starts = root.path().join("starts");
        let wm = mark_and_sleep(root.path(), &starts);
        let settings = DesktopSettings {
            server: script(root.path(), "sleep 60"),
            ..settings_for(&wm, reserved.range())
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

    /// Waits until `pid` is no longer running; a zombie or reaped process
    /// counts as dead.
    #[cfg(target_os = "linux")]
    async fn wait_until_not_running(pid: u32, what: &str) {
        let running = |pid: u32| match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !matches!(
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().next()),
                Some("Z") | Some("X")
            ),
            Err(_) => false,
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while running(pid) {
            assert!(tokio::time::Instant::now() < deadline, "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancelling_input_method_start_kills_the_launched_ibus_daemon() {
        let displays = TestDisplays::new(1);
        let display = *displays.range().start();
        let root = tempfile::tempdir().expect("a temporary root");
        let pidfile = root.path().join("ibus.pid");
        let mut settings = settings_for("true", displays.range());
        settings.ibus = Some(script(
            root.path(),
            &format!("echo $$ > '{}'; sleep 60", pidfile.display()),
        ));
        let task = tokio::spawn(async move {
            let _ = super::start_input_method(&settings, display).await;
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pidfile)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the input method did not start"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        task.abort();
        let _ = task.await;
        wait_until_not_running(
            pid,
            "a cancelled start leaked the separately grouped IBus daemon",
        )
        .await;
        let _ = std::fs::remove_dir_all(
            crate::ibus_input::bus_path(display)
                .parent()
                .expect("the IBus socket has a parent"),
        );
    }

    #[cfg(unix)]
    fn sleeper() -> tokio::process::Child {
        let mut command = tokio::process::Command::new("sleep");
        command
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        super::start(command, "a test child").expect("the test child starts")
    }

    #[cfg(target_os = "linux")]
    fn desktop_with_stalled_input(
        display: u16,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> super::Desktop {
        super::Desktop {
            address: ScreenAddress::of(display),
            server: sleeper(),
            manager: sleeper(),
            browser: Some(sleeper()),
            ibus: None,
            input: Some(Arc::new(crate::ibus_input::IbusInput::stalled_for_test(
                entered, release,
            ))),
            input_needs_restart: false,
            x_pid: 0,
            browser_pipe: None,
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_or_shutting_down_desktops_never_blocks_a_worker_on_ibus_drop() {
        let root = tempfile::tempdir().expect("a temporary root");
        let displays = TestDisplays::new(2);
        let mut range = displays.range();
        let first_display = range.next().expect("two reserved displays");
        let second_display = range.next().expect("two reserved displays");
        let (entered1_tx, entered1_rx) = std::sync::mpsc::channel();
        let (release1_tx, release1_rx) = std::sync::mpsc::channel();
        let (entered2_tx, entered2_rx) = std::sync::mpsc::channel();
        let (release2_tx, release2_rx) = std::sync::mpsc::channel();
        let desktops = Arc::new(Desktops::new(root.path(), settings("true")));
        {
            let mut inner = desktops.inner.lock().expect("the desktop table");
            inner.insert(
                "bot-1".to_owned(),
                desktop_with_stalled_input(first_display, entered1_tx, release1_rx),
            );
            inner.insert(
                "bot-2".to_owned(),
                desktop_with_stalled_input(second_display, entered2_tx, release2_rx),
            );
        }
        entered1_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the first engine thread runs");
        entered2_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the second engine thread runs");

        let stopping = {
            let desktops = Arc::clone(&desktops);
            tokio::spawn(async move { desktops.stop("bot-1").await })
        };
        let stopped = tokio::time::timeout(Duration::from_secs(5), stopping).await;
        release1_tx
            .send(())
            .expect("the first stalled thread wakes");
        assert!(
            matches!(stopped, Ok(Ok(()))),
            "stop waited for the IBus engine thread instead of detaching its drop"
        );

        let shutting_down = {
            let desktops = Arc::clone(&desktops);
            tokio::spawn(async move { desktops.shutdown().await })
        };
        let shut_down = tokio::time::timeout(Duration::from_secs(5), shutting_down).await;
        release2_tx
            .send(())
            .expect("the second stalled thread wakes");
        assert!(
            matches!(shut_down, Ok(Ok(()))),
            "shutdown waited for an IBus engine thread instead of detaching its drop"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_display_another_server_listens_on_is_never_served() {
        let root = tempfile::tempdir().expect("a temporary root");
        // Something else holds the display and stays up, so the display is
        // skipped instead of serving the stranger's picture.
        let listening = listen_on();
        let address = listening.address.clone();
        let settings = settings_for("true", address.display..=address.display);
        let desktops = Desktops::new(root.path(), settings);
        let error = desktops
            .ensure("bot-1")
            .await
            .expect_err("another server holds the display");
        assert!(matches!(error, ScreenError::Unavailable(_)), "{error}");
        drop(listening);
        assert!(
            !address.vnc_socket.exists(),
            "dropping the listening fixture cleans up its RFB socket"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_stale_rfb_socket_is_removed_and_its_display_reused() {
        let root = tempfile::tempdir().expect("a temporary root");
        // A server that crashed leaves its socket file behind. It must not make
        // the display unusable forever. A dropped listener leaves exactly that:
        // an AF_UNIX socket nothing answers on.
        let mut listening = listen_on();
        let address = listening.address.clone();
        drop(listening.listener.take());
        let idle = script(root.path(), "sleep 60");
        let settings = settings_for(&idle, address.display..=address.display);
        let desktops =
            Desktops::new_with_ready(root.path(), settings, std::sync::Arc::new(|_, _| true));
        let served = desktops
            .ensure("bot-1")
            .await
            .expect("the stale display is reused");
        assert_eq!(served.vnc_socket, address.vnc_socket);
        assert!(
            !address.vnc_socket.exists(),
            "the stale socket file is removed before the start"
        );
        desktops.stop("bot-1").await;
        drop(listening);
    }

    /// Builds a display's files inside one test's own directory.
    #[cfg(unix)]
    fn display_in(directory: &std::path::Path) -> super::DisplayFiles {
        super::DisplayFiles {
            lock: directory.join("X-lock"),
            x11: directory.join("X11.sock"),
            vnc: directory.join("vnc.sock"),
            manager_home: directory.join("window-manager"),
            #[cfg(target_os = "linux")]
            ibus: directory.join("ibus"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_display_is_never_claimed_while_anything_still_answers_on_it() {
        let directory = tempfile::tempdir().expect("a temporary folder");
        let files = display_in(directory.path());

        // A lock naming a live process holds the display.
        std::fs::write(&files.lock, std::process::id().to_string()).expect("a live lock");
        assert!(
            !super::claim_display(&files).await,
            "a live lock is never ignored"
        );
        std::fs::remove_file(&files.lock).expect("the test lock is removed");

        // An answering X11 socket holds the display, even when the RFB socket
        // is quiet.
        let x11 = tokio::net::UnixListener::bind(&files.x11).expect("a test X11 socket");
        assert!(
            !super::claim_display(&files).await,
            "a live X11 socket holds the display"
        );
        drop(x11);
        std::fs::remove_file(&files.x11).expect("the test X11 socket is removed");

        // An answering RFB socket holds the display.
        let vnc = tokio::net::UnixListener::bind(&files.vnc).expect("a test RFB socket");
        assert!(
            !super::claim_display(&files).await,
            "a live RFB socket holds the display"
        );

        // A quiet display is claimed, and a stale RFB file is cleared for it.
        drop(vnc);
        assert!(
            super::claim_display(&files).await,
            "a display nothing answers on is free"
        );
        assert!(
            !files.vnc.exists(),
            "the proven-stale RFB socket file is gone"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_never_removes_the_files_of_a_live_server() {
        let directory = tempfile::tempdir().expect("a temporary folder");
        let files = display_in(directory.path());
        let x11 = tokio::net::UnixListener::bind(&files.x11).expect("a test X11 socket");
        let vnc = tokio::net::UnixListener::bind(&files.vnc).expect("a test RFB socket");
        std::fs::write(&files.lock, std::process::id().to_string()).expect("a live lock");
        std::fs::create_dir_all(&files.manager_home).expect("a manager scratch home");

        super::clean_display_files(&files).await;
        assert!(files.lock.exists(), "a live lock is never unlinked");
        assert!(files.x11.exists(), "a live X11 socket is never unlinked");
        assert!(
            files.vnc.exists(),
            "nothing is removed while the display is held"
        );
        assert!(
            files.manager_home.exists(),
            "a live window manager scratch home is never removed"
        );

        // A dead server's lock and quiet paths are the stopped desktop's own
        // remains, so a cleanup removes them. Dropped listeners leave exactly
        // the socket files a crashed server would.
        drop(x11);
        drop(vnc);
        let mut dead = tokio::process::Command::new("true")
            .spawn()
            .expect("a child");
        let dead_pid = dead.id().expect("a pid");
        dead.wait().await.expect("the child exits");
        std::fs::write(&files.lock, dead_pid.to_string()).expect("a dead lock");
        super::clean_display_files(&files).await;
        assert!(!files.lock.exists(), "the dead lock is removed");
        assert!(!files.x11.exists(), "the stale X11 socket is removed");
        assert!(!files.vnc.exists(), "the stale RFB socket is removed");
        assert!(
            !files.manager_home.exists(),
            "the window manager scratch home is removed on cleanup"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancelled_stop_kills_the_process_groups_it_removed() {
        let mut child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .expect("a child that leads its own group");
        let pid = child.id().expect("a pid");
        {
            // The teardown future is dropped, as a cancelled eviction would
            // drop it, so only the armed guard can end the group.
            let _guard = super::StopGuard {
                pids: vec![pid],
                manager_home: None,
                armed: true,
            };
        }
        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("the guard kills the process group")
            .expect("the child is reaped");
        assert!(!status.success(), "the killed child did not exit cleanly");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_disarmed_stop_guard_leaves_the_graceful_teardown_in_charge() {
        let mut child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .expect("a child that leads its own group");
        let pid = child.id().expect("a pid");
        {
            let mut guard = super::StopGuard {
                pids: vec![pid],
                manager_home: None,
                armed: true,
            };
            guard.disarm();
        }
        assert!(
            child.try_wait().expect("the child is watched").is_none(),
            "a disarmed guard does not kill the programs it handed over"
        );
        let _ = child.start_kill();
        let _ = child.wait().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancelled_shutdown_kills_every_drained_desktop_group() {
        let root = tempfile::tempdir().expect("a temporary root");
        // The programs ignore SIGTERM, so tearing down the first desktop still
        // waits when the shutdown future is cancelled.
        let stubborn = script(root.path(), "trap '' TERM; sleep 60");
        let reserved = TestDisplays::new(3);
        let settings = settings_for(&stubborn, reserved.range());
        let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
        desktops.ensure("bot-1").await.expect("the first desktop");
        desktops.ensure("bot-2").await.expect("the second desktop");
        // Every program of both desktops leads its own process group.
        let groups: Vec<u32> = desktops
            .group_pids("bot-1")
            .expect("the first desktop runs")
            .into_iter()
            .chain(
                desktops
                    .group_pids("bot-2")
                    .expect("the second desktop runs"),
            )
            .filter(|pid| *pid != 0)
            .collect();
        assert_eq!(groups.len(), 6, "three process groups per desktop");

        // Cancel the shutdown while the first desktop's graceful teardown
        // waits on programs that ignore SIGTERM.
        let cancelled = tokio::time::timeout(Duration::from_millis(100), desktops.shutdown()).await;
        assert!(
            cancelled.is_err(),
            "the teardown outlives the cancellation, as the test requires"
        );
        for pid in groups {
            await_group_gone(pid).await;
        }
        // The cancelled shutdown never reached `clean_display`; remove the
        // window-manager scratch homes explicitly so the test leaves nothing in
        // `TMPDIR`.
        for display in reserved.range() {
            super::clean_display(root.path(), display).await;
        }
    }

    /// Waits until a process id is gone and reaped.
    #[cfg(unix)]
    async fn await_group_gone(pid: u32) {
        for _ in 0..300 {
            if !process_exists(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("process {pid} survived a cancelled shutdown");
    }

    #[tokio::test]
    async fn a_shut_down_manager_starts_nothing() {
        let root = tempfile::tempdir().expect("a temporary root");
        let settings = settings("true");
        let desktops = Desktops::new(root.path(), settings);
        desktops.shutdown().await;
        let error = desktops.ensure("bot-1").await.expect_err("closed");
        assert!(matches!(error, ScreenError::Unavailable(_)), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restart_browser_refuses_when_closed_or_x_server_dead_and_falls_back() {
        use std::sync::atomic::{AtomicU32, Ordering};

        // Helper to inject a poisoned BrowserSession so `perform_browser`
        // enters its browser-restart recovery path.
        async fn poison_session(desktops: &Desktops, root: &std::path::Path) {
            let (commands, server_commands) =
                std::os::unix::net::UnixStream::pair().expect("command pair");
            let (responses, server_responses) =
                std::os::unix::net::UnixStream::pair().expect("response pair");
            drop(server_commands);
            drop(server_responses);
            let mut dead = crate::browser::BrowserSession::new();
            dead.attach(crate::browser::BrowserPipes::from_std(commands, responses))
                .expect("the closed pipe attaches");
            let failed = crate::browser::perform(
                &mut dead,
                "bot-1",
                None,
                root,
                &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
            )
            .await;
            assert!(failed.is_err());
            assert!(dead.needs_restart());
            desktops
                .browser_sessions
                .lock()
                .expect("session lock")
                .insert("bot-1".to_owned(), Arc::new(tokio::sync::Mutex::new(dead)));
        }

        // Case 1: closed manager refuses restart_browser with Unavailable and
        // `perform_browser` propagates it without spawning a replacement.
        {
            let root = tempfile::tempdir().expect("a temporary root");
            let starts = root.path().join("browser-starts");
            let program = script(
                root.path(),
                &format!(
                    "printf '%s\\n' \"$*\" >> '{}'; exec 3<&- 4>&-; sleep 60",
                    starts.display()
                ),
            );
            let displays = TestDisplays::new(2);
            let settings = DesktopSettings {
                server: program.clone(),
                window_manager: program.clone(),
                browser: program,
                displays: displays.range(),
                ready_limit: Duration::from_millis(300),
                ..settings("x")
            };
            let desktops = Desktops::new_with_ready(root.path(), settings, Arc::new(|_, _| true));
            desktops.ensure("bot-1").await.expect("the desktop starts");
            let (x_pid, _) = desktops.pids("bot-1").expect("running");
            let browser_starts = || {
                std::fs::read_to_string(&starts)
                    .unwrap_or_default()
                    .lines()
                    .filter(|line| line.contains("--remote-debugging-pipe"))
                    .count()
            };
            assert_eq!(browser_starts(), 1);

            desktops.close();
            let err = desktops
                .restart_browser("bot-1")
                .await
                .expect_err("closed manager refuses browser restart");
            assert!(matches!(err, ScreenError::Unavailable(_)), "{err}");

            poison_session(&desktops, root.path()).await;
            let err = desktops
                .perform_browser(
                    "bot-1",
                    None,
                    &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
                )
                .await
                .expect_err("closed manager fails perform_browser");
            assert!(err.contains("stopped serving screens"), "{err}");
            assert_eq!(
                browser_starts(),
                1,
                "no replacement browser spawned after close"
            );
            assert_eq!(desktops.pids("bot-1").expect("still in table").0, x_pid);
            desktops.shutdown().await;
        }

        // Case 2: dead X server refuses browser-only restart (Starting) and
        // `perform_browser` falls back to a full desktop rebuild.
        {
            let root = tempfile::tempdir().expect("a temporary root");
            let starts = root.path().join("browser-starts");
            let program = script(
                root.path(),
                &format!(
                    "printf '%s\\n' \"$*\" >> '{}'; exec 3<&- 4>&-; sleep 60",
                    starts.display()
                ),
            );
            let dead_x_pid = Arc::new(AtomicU32::new(0));
            let probe = {
                let dead_x_pid = Arc::clone(&dead_x_pid);
                Arc::new(move |pid: u32, _: &ScreenAddress| {
                    pid != dead_x_pid.load(Ordering::SeqCst)
                })
            };
            let displays = TestDisplays::new(2);
            let settings = DesktopSettings {
                server: program.clone(),
                window_manager: program.clone(),
                browser: program,
                displays: displays.range(),
                ready_limit: Duration::from_millis(300),
                ..settings("x")
            };
            let desktops = Desktops::new_with_ready(root.path(), settings, probe);
            desktops.ensure("bot-1").await.expect("the desktop starts");
            let (old_x_pid, _) = desktops.pids("bot-1").expect("running");
            let browser_starts = || {
                std::fs::read_to_string(&starts)
                    .unwrap_or_default()
                    .lines()
                    .filter(|line| line.contains("--remote-debugging-pipe"))
                    .count()
            };
            assert_eq!(browser_starts(), 1);

            // Mark the first X server dead: browser-only restart must refuse
            // without spawning a browser onto the dead display.
            dead_x_pid.store(old_x_pid, Ordering::SeqCst);
            let err = desktops
                .restart_browser("bot-1")
                .await
                .expect_err("dead X server refuses browser-only restart");
            assert!(matches!(err, ScreenError::Starting(_)), "{err}");
            assert_eq!(
                browser_starts(),
                1,
                "browser-only restart must not spawn onto a dead X server"
            );

            // `perform_browser` falls back to rebuilding the whole desktop.
            poison_session(&desktops, root.path()).await;
            let err = desktops
                .perform_browser(
                    "bot-1",
                    None,
                    &crate::screen_driver::ScreenCommand::BrowserSnapshot { query: None },
                )
                .await
                .expect_err("replacement closed pipe still fails CDP");
            assert!(err.contains("browser tools are unavailable"), "{err}");
            assert_eq!(browser_starts(), 2, "full fallback rebuilt the desktop");
            assert_ne!(
                desktops.pids("bot-1").expect("rebuilt desktop running").0,
                old_x_pid,
                "fallback replaced the dead X server"
            );
            desktops.shutdown().await;
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restart_browser_does_not_hold_table_lock_while_reaping_slow_browser() {
        let root = tempfile::tempdir().expect("a temporary root");
        let idle = script(root.path(), "sleep 60");
        let displays = TestDisplays::new(2);
        let settings = DesktopSettings {
            server: idle.clone(),
            window_manager: idle.clone(),
            browser: idle,
            displays: displays.range(),
            ready_limit: Duration::from_millis(300),
            ..settings("x")
        };
        let desktops = Arc::new(Desktops::new_with_ready(
            root.path(),
            settings,
            Arc::new(|_, _| true),
        ));
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let (x_pid, old_browser_pid) = desktops.pids("bot-1").expect("running");

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        *desktops
            .browser_replace_pause
            .lock()
            .expect("the pause lock is not poisoned") = Some((entered_tx, release_rx));

        let restarting = tokio::spawn({
            let desktops = Arc::clone(&desktops);
            async move { desktops.restart_browser("bot-1").await }
        });

        // `replace_browser_locked` has taken `desktop.browser` out of the
        // table and released `self.inner`; it stays parked at the test gate
        // until we verify concurrent readers can inspect the table without
        // blocking.
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("timed out waiting for browser replacement to release table lock")
            .expect("browser replacement reached mid-restart pause");
        {
            let inner = desktops
                .inner
                .try_lock()
                .expect("table lock must be unlocked while browser replacement is in flight");
            assert!(
                inner
                    .get("bot-1")
                    .is_some_and(|desktop| desktop.browser.is_none()),
                "desktop.browser is absent while replacement is in flight"
            );
        }
        assert!(desktops.address("bot-1").is_some());
        assert_eq!(desktops.running_bots(), vec!["bot-1".to_owned()]);

        let _ = release_tx.send(());

        restarting
            .await
            .expect("restart task joined")
            .expect("restart_browser succeeded");
        let (same_x_pid, new_browser_pid) = desktops.pids("bot-1").expect("running");
        assert_eq!(same_x_pid, x_pid, "the X server stayed up");
        assert_ne!(new_browser_pid, 0, "the replacement browser is attached");
        assert_ne!(new_browser_pid, old_browser_pid, "the browser was replaced");
        desktops.stop("bot-1").await;
    }
}
