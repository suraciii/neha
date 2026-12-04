//! The screens clients are watching.
//!
//! A screen is two connections that meet here: the viewer's, and the Computer's
//! own connection for that viewer. The Space copies bytes between them and
//! reads nothing, so the picture never depends on what the Space understands.
//!
//! A session also says who holds its keyboard and mouse. Control belongs to a
//! User's account rather than to one connection: one account holds a screen at
//! a time, the Space forwards only that account's input, and the screen waits
//! for the account to reconnect for a grace period before it goes back to its
//! Bots. The Space is the authority; the `control` module owns that state machine.
//!
//! A session outlives one connection at either end: the viewer's client may
//! reload while the Computer is still starting its desktop, and a screen that
//! fails says why to a viewer that is still waiting.

pub(crate) mod control;

pub use control::{
    CONTROL_GRACE, ControlChange, ControlClaim, ControlGrace, ControlRefusal, EndedBotScreens,
    EndedControl, EndedScreen, HeldScreen,
};
pub(crate) use control::{ControlResume, control_resume_drafts, resume_if_free, run_resumed_draft};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use control::{pause_move_for_test, pause_resume_free_for_test};

use control::Control;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha_computer::channel::ControlEvent;
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc;

/// The shortest interval between two pointer moves the Space forwards.
///
/// A desktop does not need pointer motion faster than a screen can show it;
/// moves that arrive inside the interval wait and are replaced, so only the
/// freshest position is sent and no position is sent late.
pub const POINTER_INTERVAL: Duration = Duration::from_micros(16_667);

/// What the Space tells a viewer about its screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenEvent {
    /// The next piece of the picture, as the Computer's VNC server wrote it.
    Bytes(Vec<u8>),
    /// The screen could not be served.
    Failed(String),
    /// The screen ended.
    Stopped,
    /// The Bot moved to another Computer, so this watch can no longer see its
    /// screen: the viewer is told why before the connection ends.
    Moved,
    /// Another client gave the control back, so the viewer's panel learns
    /// that its keyboard and mouse no longer reach the screen.
    ControlReleased,
}

/// The most frames one screen connection may have in flight in either
/// direction before the slow end is told to keep up.
pub const SCREEN_QUEUE: usize = 32;

/// One viewer's message on a screen connection.
///
/// The picture travels as binary frames and is relayed untouched. A text frame
/// is control, and a viewer sends only these three:
///
/// ```text
/// {"type":"control","action":"claim"}
/// {"type":"control","action":"release"}
/// {"type":"input","event":{"kind":"pointer","x":100,"y":50}}
/// ```
///
/// The event inside an input frame is the Computer's `ControlEvent`: a
/// `pointer` in display coordinates, a `button` press or release, a wheel
/// `delta`, or a `key` by keysym. The Space forwards an input frame only while
/// that session holds control and drops every other viewer's silently. The
/// Space answers a claim or a release with `/api/screens` JSON carrying
/// `{"type":"control","controlled":true}` or `...false`, and answers a refused
/// claim with `{"error":"..."}`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewerFrame {
    /// Takes the screen's keyboard and mouse, or gives them back.
    Control {
        /// What the viewer does.
        action: ViewerAction,
    },
    /// Carries one input event, forwarded only while this session controls.
    Input {
        /// The event the desktop should see.
        event: ControlEvent,
    },
}

/// What a viewer does with a screen's control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewerAction {
    /// Takes the keyboard and mouse.
    Claim,
    /// Gives them back.
    Release,
}

/// Returns the Space's answer to a claim or a release: who holds the screen.
///
/// A viewer does not have to track its own claim from its request alone: the
/// Space states the result, so a reload or a reconnection learns it.
#[must_use]
pub fn control_state(controlled: bool) -> String {
    serde_json::json!({ "type": "control", "controlled": controlled }).to_string()
}

/// One viewer's screen session.
struct Session {
    /// The Computer whose screen it shows.
    computer: Id,
    /// The Bot whose screen it shows.
    bot: Id,
    shared: bool,
    /// The account watching; only it may take control through this session.
    account: Id,
    /// The viewer's frames, until the Computer's connection takes them.
    from_viewer: Option<mpsc::Receiver<Vec<u8>>>,
    /// What the viewer is told.
    to_viewer: mpsc::Sender<ScreenEvent>,
    /// Ends the relay without depending on its picture queue.
    cancel: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Session>,
    /// The screens a User holds, by Computer and Bot.
    controls: HashMap<(Id, Id), Control>,
    /// One ordering guard per screen.
    ///
    /// Every control change and the Computer notice it sends happen under the
    /// pair's guard, so a claim, a release, the grace's end, a move's end, and
    /// a reconnect's restatement reach the Computer in the order the Space
    /// applied them. A guard is never removed: a caller that read one cannot
    /// race a newer guard for the same pair.
    guards: HashMap<(Id, Option<Id>), Arc<AsyncMutex<()>>>,
}

/// The screens this Space relays, by session.
pub struct Screens {
    state: Option<Arc<Mutex<crate::state::State>>>,
    inner: Mutex<Inner>,
    /// How long control survives its viewer's disconnect, in milliseconds.
    grace: AtomicU64,
    /// The shortest interval between two forwarded pointer moves, in
    /// microseconds.
    pointer_interval: AtomicU64,
}

impl Default for Screens {
    fn default() -> Self {
        Self {
            state: None,
            inner: Mutex::new(Inner::default()),
            grace: AtomicU64::new(CONTROL_GRACE.as_millis() as u64),
            pointer_interval: AtomicU64::new(POINTER_INTERVAL.as_micros() as u64),
        }
    }
}

/// The viewer's end of a session.
pub struct Viewer {
    /// The session's name.
    pub session: String,
    /// The Computer that owes it a picture.
    pub computer: Id,
    /// The Bot whose screen it shows.
    pub bot: Id,
    /// The account watching.
    pub account: Id,
    /// Frames the viewer sends.
    pub to_computer: mpsc::Sender<Vec<u8>>,
    /// What the viewer is told.
    pub to_viewer: mpsc::Receiver<ScreenEvent>,
    /// Ends the relay when the session is taken away.
    pub cancelled: tokio::sync::watch::Receiver<bool>,
    /// Whether this viewer takes back control its account left waiting.
    ///
    /// A reconnected viewer inherits the account's control without claiming
    /// it again: control belongs to the User, not to the socket that took it.
    pub inherited_control: bool,
}

/// What closing one session did to the screen it showed.
pub struct Closed {
    /// The Computer the session was on.
    pub computer: Id,
    /// The Bot whose screen it showed.
    pub bot: Id,
    /// The control that now waits for its account, when this session held it.
    pub grace: Option<ControlGrace>,
}

impl Screens {
    pub(crate) fn with_state(state: Arc<Mutex<crate::state::State>>) -> Self {
        Self {
            state: Some(state),
            ..Self::default()
        }
    }
    /// Opens a session for one viewer and returns its name and ends.
    ///
    /// A viewer of the account that holds a screen inside its reconnect grace
    /// takes control back as it opens: the account keeps what it had, and the
    /// new connection becomes the one the Space forwards input from.
    pub fn open(&self, computer: Id, bot: Id, account: Id) -> Viewer {
        self.open_scoped(computer, bot, account, false)
    }

    pub(crate) fn open_scoped(&self, computer: Id, bot: Id, account: Id, shared: bool) -> Viewer {
        let session = Id::new().to_string();
        let (to_computer, from_viewer) = mpsc::channel(SCREEN_QUEUE);
        let (to_viewer, viewer_events) = mpsc::channel(SCREEN_QUEUE);
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let mut inherited_control = false;
        if let Ok(mut inner) = self.inner.lock() {
            // Whether this viewer may take its account's waiting control back
            // is decided under the screen's guard in [`Screens::inherit`],
            // where the grace deadline can be checked against a claim or a
            // release racing the reconnection.
            inherited_control = inner
                .controls
                .get(&(computer, bot))
                .is_some_and(|control| control.account == account && control.session.is_none());
            inner.sessions.insert(
                session.clone(),
                Session {
                    computer,
                    bot,
                    account,
                    shared,
                    from_viewer: Some(from_viewer),
                    to_viewer,
                    cancel,
                },
            );
        }
        Viewer {
            session,
            computer,
            bot,
            account,
            to_computer,
            to_viewer: viewer_events,
            cancelled,
            inherited_control,
        }
    }

    /// Hands the Computer's connection the other end of a session.
    ///
    /// A Computer may only attach to its own sessions: a session names the
    /// Computer when it opens, and the channel that carries it is already
    /// authenticated as that Computer.
    pub fn attach(
        &self,
        session: &str,
        computer: Id,
    ) -> Option<(mpsc::Sender<ScreenEvent>, mpsc::Receiver<Vec<u8>>)> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.sessions.get_mut(session)?;
        if entry.computer != computer {
            return None;
        }
        let from_viewer = entry.from_viewer.take()?;
        Some((entry.to_viewer.clone(), from_viewer))
    }

    /// Tells a waiting viewer what happened to its screen.
    ///
    /// The report names the Computer that owes it: only the Computer serving
    /// the session may end it.
    pub fn report(&self, session: &str, computer: Id, event: ScreenEvent) {
        let sender = self.inner.lock().ok().and_then(|inner| {
            inner
                .sessions
                .get(session)
                .filter(|entry| entry.computer == computer)
                .map(|entry| entry.to_viewer.clone())
        });
        if let Some(sender) = sender {
            // A viewer that stopped reading is gone; the session is closed by
            // its own task.
            let _ = sender.try_send(event);
        }
    }

    /// Returns the Bots whose screens a client is watching.
    #[must_use]
    pub fn watched_bots(&self) -> Vec<(Id, Id)> {
        self.inner
            .lock()
            .map(|inner| {
                inner
                    .sessions
                    .values()
                    .map(|entry| (entry.computer, entry.bot))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The shortest interval between two pointer moves the Space forwards.
    #[must_use]
    pub fn pointer_interval(&self) -> Duration {
        Duration::from_micros(self.pointer_interval.load(Ordering::Relaxed))
    }

    /// Changes the pointer interval, so a test can observe a coalesced move.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_pointer_interval(&self, interval: Duration) {
        self.pointer_interval
            .store(interval.as_micros() as u64, Ordering::Relaxed);
    }
}

/// Limits pointer motion to one screen to [`POINTER_INTERVAL`].
///
/// A move inside the interval waits; a later move replaces it, so only the
/// freshest position is sent and nothing is sent late. An event that is not a
/// pointer move flushes the waiting position first, so a click, a wheel turn,
/// or a key always reaches the desktop at the pointer position it was made at.
pub struct PointerThrottle {
    /// The shortest interval between two sends.
    interval: Duration,
    /// When the last pointer position left, if one has.
    sent: Option<Instant>,
    /// The position waiting for the interval to pass.
    pending: Option<(u16, u16)>,
}

impl PointerThrottle {
    /// Builds a throttle with one interval.
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            sent: None,
            pending: None,
        }
    }

    /// Offers one pointer position and returns the one to send now, if any.
    ///
    /// The first position goes at once; a position inside the interval waits.
    #[must_use]
    pub fn offer(&mut self, x: u16, y: u16, now: Instant) -> Option<(u16, u16)> {
        if self
            .sent
            .is_none_or(|sent| now.duration_since(sent) >= self.interval)
        {
            self.sent = Some(now);
            self.pending = None;
            return Some((x, y));
        }
        self.pending = Some((x, y));
        None
    }

    /// Returns how long the waiting position must wait.
    #[must_use]
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.pending?;
        let sent = self.sent?;
        Some(
            (sent + self.interval)
                .checked_duration_since(now)
                .unwrap_or_default(),
        )
    }

    /// Takes the waiting position once its wait has passed.
    ///
    /// Returns `None` before the interval ends; a timer that wakes early asks
    /// again rather than sending two positions inside one interval.
    pub fn take_due(&mut self, now: Instant) -> Option<(u16, u16)> {
        let sent = self.sent?;
        if now.duration_since(sent) < self.interval {
            return None;
        }
        self.sent = Some(now);
        self.pending.take()
    }

    /// Takes the waiting position now, for an event that must follow it.
    pub fn flush(&mut self, now: Instant) -> Option<(u16, u16)> {
        let position = self.pending.take()?;
        self.sent = Some(now);
        Some(position)
    }

    /// Forgets a waiting position, so a screen that lost control sends no
    /// late pointer move.
    pub fn reset(&mut self) {
        self.sent = None;
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use neha::id::Id;

    use super::{PointerThrottle, SCREEN_QUEUE, ScreenEvent, Screens, ViewerFrame};

    fn screens() -> Screens {
        Screens::default()
    }

    fn viewer(screens: &Screens, computer: Id, bot: Id, account: Id) -> super::Viewer {
        screens.open(computer, bot, account)
    }

    #[tokio::test]
    async fn a_viewer_and_its_computer_meet_on_one_session() {
        let screens = screens();
        let computer = Id::new();
        let bot = Id::new();
        let mut viewer = viewer(&screens, computer, bot, Id::new());
        let (to_viewer, mut from_viewer) = screens
            .attach(&viewer.session, computer)
            .expect("the session belongs to this Computer");
        viewer.to_computer.send(vec![1, 2, 3]).await.expect("sent");
        assert_eq!(from_viewer.recv().await, Some(vec![1, 2, 3]));
        to_viewer
            .send(ScreenEvent::Bytes(vec![9]))
            .await
            .expect("sent");
        assert_eq!(
            viewer.to_viewer.recv().await,
            Some(ScreenEvent::Bytes(vec![9]))
        );
        let closed = screens.close(&viewer.session).expect("the session ends");
        assert_eq!((closed.computer, closed.bot), (computer, bot));
        assert!(screens.close(&viewer.session).is_none());
    }

    #[test]
    fn a_computer_attaches_only_to_its_own_screens() {
        let screens = screens();
        let viewer = viewer(&screens, Id::new(), Id::new(), Id::new());
        assert!(screens.attach(&viewer.session, Id::new()).is_none());
        assert!(screens.attach("no-such-session", Id::new()).is_none());
    }

    #[test]
    fn a_computer_attaches_once() {
        let screens = screens();
        let computer = Id::new();
        let viewer = viewer(&screens, computer, Id::new(), Id::new());
        assert!(screens.attach(&viewer.session, computer).is_some());
        assert!(screens.attach(&viewer.session, computer).is_none());
    }

    #[test]
    fn a_report_reaches_the_viewer_while_it_waits() {
        let screens = screens();
        let viewer = viewer(&screens, Id::new(), Id::new(), Id::new());
        screens.report(
            &viewer.session,
            viewer.computer,
            ScreenEvent::Failed("the screen did not start".to_owned()),
        );
        assert_eq!(SCREEN_QUEUE, 32);
        let mut viewer = viewer;
        let event = viewer.to_viewer.try_recv().expect("the report is queued");
        assert_eq!(
            event,
            ScreenEvent::Failed("the screen did not start".to_owned())
        );
    }

    #[test]
    fn pointer_moves_are_coalesced_to_the_last_position() {
        let mut throttle = PointerThrottle::new(Duration::from_millis(16));
        let start = Instant::now();

        // The first move goes at once.
        assert_eq!(throttle.offer(1, 1, start), Some((1, 1)));
        // Two moves inside the interval wait, and the later one replaces the
        // earlier one.
        assert_eq!(throttle.offer(2, 2, start + Duration::from_millis(1)), None);
        assert_eq!(
            throttle.offer(3, 3, start + Duration::from_millis(10)),
            None
        );
        assert_eq!(
            throttle.wait(start + Duration::from_millis(10)),
            Some(Duration::from_millis(6))
        );
        // A timer that wakes early sends nothing.
        assert_eq!(throttle.take_due(start + Duration::from_millis(15)), None);
        // At the interval the freshest position goes.
        assert_eq!(
            throttle.take_due(start + Duration::from_millis(16)),
            Some((3, 3)),
            "only the last position is delivered, never an older one late"
        );
    }

    #[test]
    fn an_event_that_is_not_a_pointer_move_flushes_the_latest_position() {
        let mut throttle = PointerThrottle::new(Duration::from_millis(16));
        let start = Instant::now();
        assert_eq!(throttle.offer(1, 1, start), Some((1, 1)));
        assert_eq!(throttle.offer(2, 2, start + Duration::from_millis(1)), None);
        assert_eq!(
            throttle.flush(start + Duration::from_millis(2)),
            Some((2, 2)),
            "a click follows the pointer position it was made at"
        );
        assert_eq!(throttle.flush(start + Duration::from_millis(3)), None);
        // The flush counts as the interval's start for later moves.
        assert_eq!(
            throttle.offer(3, 3, start + Duration::from_millis(10)),
            None
        );
        assert_eq!(
            throttle.offer(4, 4, start + Duration::from_millis(20)),
            Some((4, 4))
        );
    }

    #[test]
    fn a_reset_forgets_a_waiting_position() {
        let mut throttle = PointerThrottle::new(Duration::from_millis(16));
        let start = Instant::now();
        assert_eq!(throttle.offer(1, 1, start), Some((1, 1)));
        assert_eq!(throttle.offer(2, 2, start), None);
        throttle.reset();
        assert_eq!(throttle.wait(start), None);
        assert_eq!(throttle.take_due(start + Duration::from_millis(100)), None);
        assert_eq!(throttle.offer(5, 5, start), Some((5, 5)));
    }

    #[test]
    fn a_viewer_frame_reads_the_control_protocol() {
        let claim: ViewerFrame =
            serde_json::from_str(r#"{"type":"control","action":"claim"}"#).unwrap();
        assert_eq!(
            claim,
            ViewerFrame::Control {
                action: super::ViewerAction::Claim
            }
        );
        let release: ViewerFrame =
            serde_json::from_str(r#"{"type":"control","action":"release"}"#).unwrap();
        assert_eq!(
            release,
            ViewerFrame::Control {
                action: super::ViewerAction::Release
            }
        );
        let input: ViewerFrame = serde_json::from_str(
            r#"{"type":"input","event":{"kind":"key","keysym":97,"pressed":true}}"#,
        )
        .unwrap();
        assert_eq!(
            input,
            ViewerFrame::Input {
                event: neha_computer::channel::ControlEvent::Key {
                    keysym: 97,
                    pressed: true,
                }
            }
        );
        // The picture is binary, so a text frame is never anything else.
        assert!(serde_json::from_str::<ViewerFrame>(r#"{"type":"picture"}"#).is_err());
        assert_eq!(
            super::control_state(true),
            r#"{"controlled":true,"type":"control"}"#
        );
    }
}
