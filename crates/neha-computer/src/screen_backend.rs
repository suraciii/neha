//! Screens a resident Computer can provide. A Hosted desktop is isolated per
//! Bot. A Local desktop belongs to the person at the machine.

use std::future::Future;
use std::time::Duration;

use crate::channel::{ControlEvent, PlatformPermission};
use crate::screen_driver::{ScreenCommand, picture_when_ready};
use crate::{Desktops, Picture, ScreenDriver};

/// The longest a Bot's `wait` action may sleep.
///
/// The tool schema derives its maximum from this execution-side limit, and the
/// limit stays below the shell's default timeout so a remote answer can arrive
/// before the Space stops waiting for it.
pub const MAX_WAIT: Duration = Duration::from_secs(25);

/// The result of one desktop action, before channel encoding.
pub enum ScreenOutput {
    /// A screenshot in the Model's image format.
    Picture(Picture),
    /// The action's ordinary textual result.
    Text(String),
}

/// The desktop operations that differ between an isolated and a shared screen.
/// Implementations own input targeting. A shared backend must refuse input
/// whose target cannot be distinguished from Neha's own process tree.
pub trait ScreenBackend {
    /// The view-only byte stream returned to the channel bridge.
    type Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static;

    /// Whether this backend has a screen it can use.
    fn supports_screen(&self) -> bool;
    /// Reads the current platform permission observations.
    fn permissions(&self) -> Vec<PlatformPermission>;
    /// Takes a screenshot or performs one Bot action.
    fn perform(
        &self,
        bot: &str,
        command: &ScreenCommand,
    ) -> impl Future<Output = Result<ScreenOutput, String>> + Send;
    /// Injects viewer events in order, without starting a desktop.
    fn inject(&self, bot: &str, events: &[ControlEvent]) -> Result<(), String>;
    /// Opens the authenticated, view-only picture stream for a Bot.
    fn watch(&self, bot: &str) -> impl Future<Output = Result<Self::Stream, String>> + Send;
}

impl ScreenBackend for Desktops {
    type Stream = crate::DesktopStream;

    fn supports_screen(&self) -> bool {
        true
    }

    fn permissions(&self) -> Vec<PlatformPermission> {
        vec![]
    }

    async fn perform(&self, bot: &str, command: &ScreenCommand) -> Result<ScreenOutput, String> {
        if command.is_app() {
            return Err("application refs require a Local Computer".into());
        }
        let display = format!(":{}", self.display(bot).await.map_err(|e| e.to_string())?);
        let driver = || ScreenDriver::open(&display).map_err(|_| "the screen did not open");
        let text = match command {
            ScreenCommand::Screenshot => {
                return picture_when_ready(&display, Duration::from_secs(20))
                    .await
                    .map(ScreenOutput::Picture)
                    .map_err(|e| e.to_string());
            }
            ScreenCommand::Type { text } => driver()?.type_text(text).map(|n| format!("typed {n}")),
            ScreenCommand::TypeSecret { text } => driver()?.type_text(text).map(|_| "done".into()),
            ScreenCommand::Key { keys } => driver()?.key_chord(keys).map(|()| "done".into()),
            ScreenCommand::Pointer { pointer } => {
                driver()?.pointer(*pointer).map(|()| "done".into())
            }
            ScreenCommand::CursorPosition => driver()?
                .pointer_position()
                .map(|(x, y)| format!("{x},{y}")),
            ScreenCommand::Wait { ms } => {
                let _driver = driver()?;
                tokio::time::sleep(Duration::from_millis(
                    (*ms).min(MAX_WAIT.as_millis() as u64),
                ))
                .await;
                Ok("done".into())
            }
            _ => return Err("unsupported Hosted screen action".into()),
        };
        text.map(ScreenOutput::Text).map_err(|e| e.to_string())
    }

    fn inject(&self, bot: &str, events: &[ControlEvent]) -> Result<(), String> {
        let address = self.address(bot).ok_or("the desktop is not running")?;
        let driver =
            ScreenDriver::open(&format!(":{}", address.display)).map_err(|e| e.to_string())?;
        // A failed release must not prevent the remaining held keys going up.
        let mut result = Ok(());
        for event in events {
            if let Err(error) = driver.inject(event.clone()) {
                result = Err(error.to_string());
            }
        }
        result
    }

    async fn watch(&self, bot: &str) -> Result<Self::Stream, String> {
        self.attach(bot)
            .await
            .map(|(_, stream)| stream)
            .map_err(|e| e.to_string())
    }
}

mod cli;
#[cfg(target_os = "linux")]
mod linux;
mod local;
#[cfg(target_os = "macos")]
mod macos;
pub(crate) mod pacing;
mod rfb;
mod watch;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(windows)]
mod windows;
pub use local::LocalApps;
pub use watch::LocalWatch;

/// The Local RFB framebuffer uses the dimensions of the bounded capture JPEG.
fn frame_point(x: u16, y: u16, width: u32, height: u32) -> Result<(u32, u32), String> {
    let display = (width, height);
    let frame = crate::picture::fit(width, height);
    let point = (u32::from(x), u32::from(y));
    if point.0 >= frame.0 || point.1 >= frame.1 || width.max(height) > u32::from(u16::MAX) {
        return Err("pointer is outside the captured screen".into());
    }
    let (x, y) = crate::picture::map_to_display(point, frame, display);
    Ok((u32::from(x), u32::from(y)))
}

/// The screen selected by the Local Computer's desktop session.
pub struct LocalScreen {
    display: Option<String>,
    /// On Linux a Wayland session has no X11 display to name; its screen goes
    /// through the desktop portal instead.
    #[cfg(target_os = "linux")]
    wayland: bool,
}

// Input belongs to the physical desktop. A channel reconnect cannot discard
// a release that a lock screen or permission change temporarily prevented.
static LOCAL_RELEASES: std::sync::Mutex<Vec<ControlEvent>> = std::sync::Mutex::new(Vec::new());

fn settle_releases(
    pending: &mut Vec<ControlEvent>,
    mut inject: impl FnMut(ControlEvent) -> Result<(), String>,
) -> Result<(), String> {
    let mut result = Ok(());
    pending.retain(|event| match inject(event.clone()) {
        Ok(()) => false,
        Err(reason) => {
            result = Err(format!("Local input awaits a safe release: {reason}"));
            true
        }
    });
    result
}

impl LocalScreen {
    /// Settle any held input before the screen can be used by another actor.
    pub fn release_held(&self, held: &mut crate::HeldInput) -> Result<(), String> {
        let mut pending = LOCAL_RELEASES
            .lock()
            .map_err(|_| "Local input state unavailable")?;
        pending.extend(held.releases());
        settle_releases(&mut pending, |event| self.inject_event(event))
    }

    /// Selects the session's screen: the desktop portal on Wayland, otherwise
    /// the X11 display named by `DISPLAY`.
    #[must_use]
    pub fn from_environment() -> Self {
        #[cfg(target_os = "linux")]
        if wayland::session_is_wayland() {
            return Self {
                display: None,
                wayland: true,
            };
        }
        Self::new(std::env::var("DISPLAY").ok())
    }

    /// Selects an X11 display explicitly, without changing the process
    /// environment.
    #[must_use]
    pub fn new(display: Option<String>) -> Self {
        Self {
            display: display.filter(|d| !d.is_empty()),
            #[cfg(target_os = "linux")]
            wayland: false,
        }
    }

    #[cfg(target_os = "linux")]
    fn driver(&self) -> Result<ScreenDriver, String> {
        ScreenDriver::open(
            self.display
                .as_deref()
                .ok_or("this Computer has no screen")?,
        )
        .map_err(|e| e.to_string())
    }

    /// Checks the current desktop in the disposable `probe-screen` process.
    pub fn probe(&self) -> std::io::Result<()> {
        #[cfg(target_os = "linux")]
        if self.wayland {
            return wayland::probe().map_err(std::io::Error::other);
        }
        #[cfg(target_os = "linux")]
        return self.driver().map(drop).map_err(std::io::Error::other);
        #[cfg(not(target_os = "linux"))]
        self.watch_picture().map(drop)
    }

    fn raw_picture(&self) -> std::io::Result<Picture> {
        #[cfg(target_os = "linux")]
        let picture = if self.wayland {
            wayland::capture().map_err(std::io::Error::other)?
        } else {
            self.driver()
                .map_err(std::io::Error::other)?
                .picture()
                .map_err(std::io::Error::other)?
        };
        #[cfg(windows)]
        let picture = windows::capture()?;
        #[cfg(target_os = "macos")]
        let picture = macos::capture()?;
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        return Err(std::io::Error::other("screen capture is unavailable"));
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        Ok(picture)
    }

    fn watch_picture(&self) -> std::io::Result<Picture> {
        watch::visible_picture(self.raw_picture()?)
    }

    /// Checks input targeting and injection on the selected desktop without sending input.
    #[must_use]
    pub fn control_available(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.wayland {
            // The portal's consent dialog is requested on first use, not here.
            return wayland::control_available();
        }
        #[cfg(target_os = "linux")]
        return self
            .display
            .as_deref()
            .is_some_and(linux::control_available);
        #[cfg(windows)]
        return windows::control_available();
        #[cfg(target_os = "macos")]
        return macos::control_available();
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        false
    }

    fn inject_event(&self, event: ControlEvent) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if self.wayland {
            return wayland::inject(event);
        }
        #[cfg(target_os = "linux")]
        return linux::inject(self.display.as_deref().ok_or("no X11 display")?, event);
        #[cfg(windows)]
        return windows::inject(event);
        #[cfg(target_os = "macos")]
        return macos::inject(event);
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        Err("Local input is unavailable".into())
    }
}

impl ScreenBackend for LocalScreen {
    type Stream = LocalWatch;

    fn supports_screen(&self) -> bool {
        self.probe().is_ok()
    }

    fn permissions(&self) -> Vec<PlatformPermission> {
        let kinds: &[&str] = if cfg!(target_os = "linux") {
            &["atspi", "portal_screencast"]
        } else if cfg!(target_os = "macos") {
            &["accessibility", "screen_recording"]
        } else {
            &[]
        };
        kinds
            .iter()
            .map(|kind| PlatformPermission {
                kind: (*kind).into(),
                state: {
                    #[cfg(target_os = "macos")]
                    if *kind == "screen_recording" {
                        macos::permission()
                    } else {
                        macos::accessibility_permission()
                    }
                    #[cfg(not(target_os = "macos"))]
                    // A portal grants screen capture and remote control through
                    // its own user dialog; there is no queryable grant state
                    // to report here, so it stays unknown rather than granted.
                    "unknown"
                }
                .into(),
            })
            .collect()
    }

    async fn perform(&self, _: &str, command: &ScreenCommand) -> Result<ScreenOutput, String> {
        if matches!(command, ScreenCommand::Screenshot) {
            // A Local Linux screenshot reads the display directly on X11 and
            // through the portal on Wayland, before any first paint.
            #[cfg(target_os = "linux")]
            let picture = self.raw_picture();
            #[cfg(not(target_os = "linux"))]
            let picture = self.watch_picture();
            picture
                .map(ScreenOutput::Picture)
                .map_err(|e| e.to_string())
        } else {
            Err("Local desktop actions require a verified application target".into())
        }
    }

    fn inject(&self, _: &str, events: &[ControlEvent]) -> Result<(), String> {
        self.release_held(&mut crate::HeldInput::default())?;
        for event in events {
            self.inject_event(event.clone())?;
        }
        Ok(())
    }

    async fn watch(&self, _: &str) -> Result<Self::Stream, String> {
        #[cfg(target_os = "linux")]
        if self.display.is_none() && !self.wayland {
            return Err("this Computer has no screen".to_owned());
        }
        LocalWatch::open(self).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    #[test]
    fn a_failed_release_survives_until_its_own_target_can_accept_it() {
        let up = ControlEvent::Key {
            keysym: 0xffe1,
            pressed: false,
        };
        let click = ControlEvent::Button {
            button: 1,
            pressed: false,
        };
        let mut outstanding = vec![up.clone(), click];
        assert!(
            settle_releases(&mut outstanding, |event| if event == up {
                Err("uncertain focus".into())
            } else {
                Ok(())
            })
            .is_err()
        );
        assert_eq!(outstanding, [up]);
        assert!(settle_releases(&mut outstanding, |_| Ok(())).is_ok());
        assert!(outstanding.is_empty());
    }
}
