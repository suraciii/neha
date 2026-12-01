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
//! Bots. The Space is the authority; this module is the whole state machine.
//!
//! A session outlives one connection at either end: the viewer's client may
//! reload while the Computer is still starting its desktop, and a screen that
//! fails says why to a viewer that is still waiting.

mod control;

#[cfg(any(test, feature = "test-support"))]
pub(crate) use control::pause_resume_free_for_test;
pub(crate) use control::{ControlResume, control_resume_drafts, resume_if_free, run_resumed_draft};

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha_computer::channel::ControlEvent;
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc;

/// How long control survives its viewer's disconnect: two minutes.
///
/// Long enough for a network drop to recover while its User is on a sign-in
/// page, short enough that a closed laptop gives the screen back.
pub const CONTROL_GRACE: Duration = Duration::from_secs(120);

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
    /// The account watching; only it may take control through this session.
    account: Id,
    /// The viewer's frames, until the Computer's connection takes them.
    from_viewer: Option<mpsc::Receiver<Vec<u8>>>,
    /// What the viewer is told.
    to_viewer: mpsc::Sender<ScreenEvent>,
    /// Ends the relay without depending on its picture queue.
    cancel: tokio::sync::watch::Sender<bool>,
}

/// One screen's keyboard and mouse, while an account holds them or may
/// reconnect to them.
struct Control {
    /// The account holding control.
    account: Id,
    /// The session whose input the Space forwards, while its connection lives.
    session: Option<String>,
    /// The last session that held control, named in the report of its end.
    last_session: String,
    /// When the reconnect grace ends, while no session holds control.
    deadline: Option<Instant>,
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
    guards: HashMap<(Id, Id), Arc<AsyncMutex<()>>>,
}

impl Inner {
    /// Returns the change giving back one account's control, without applying
    /// it.
    fn pending_release(&self, computer: Id, bot: Id, account: Id) -> Option<ControlChange> {
        let control = self.controls.get(&(computer, bot))?;
        if control.account != account {
            return None;
        }
        Some(ControlChange::Released {
            session: control
                .session
                .clone()
                .unwrap_or_else(|| control.last_session.clone()),
            computer,
            bot,
            controller: control.account,
        })
    }

    /// Takes back the control a screen's account holds.
    ///
    /// One implementation for both ways a control ends by the User's choice:
    /// a viewer's release and a command that releases the screen by name.
    fn release_control(&mut self, computer: Id, bot: Id, account: Id) -> Option<ControlChange> {
        let change = self.pending_release(computer, bot, account)?;
        self.controls.remove(&(computer, bot));
        Some(change)
    }
}

/// The screens this Space relays, by session.
pub struct Screens {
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

/// What one session's claim finds of the screen it wants.
enum ClaimState {
    /// Nobody holds the screen.
    Free,
    /// This session already routes the screen's input.
    ThisSession,
    /// Another session of the same account holds it.
    OtherSession,
    /// The account holds it inside its reconnect grace.
    Waiting,
    /// The account's grace ended but no timer expired it yet.
    Expired,
    /// Another account holds the screen.
    OtherAccount,
}

/// What one claim did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlClaim {
    /// The claim took control that was not held before; the caller records it.
    Claimed(ControlChange),
    /// The session now routes its screen's input, but no control changed
    /// hands: it already held it, or took it back from its account's grace.
    AlreadyHeld,
}

/// A change in who holds one screen's keyboard and mouse.
///
/// The state machine changes its own state and returns what happened; the
/// caller turns a change into the Computer's `ControlMode` frame and into the
/// record's `neha.computer.control` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlChange {
    /// An account took the screen.
    Claimed {
        /// The session whose input the Space now forwards.
        session: String,
        /// The Computer the screen lives on.
        computer: Id,
        /// The Bot whose screen it is.
        bot: Id,
        /// The account that took it.
        controller: Id,
    },
    /// The account gave the screen back.
    Released {
        /// The session whose input the Space forwarded.
        session: String,
        /// The Computer the screen lives on.
        computer: Id,
        /// The Bot whose screen it is.
        bot: Id,
        /// The account that gave it back.
        controller: Id,
    },
    /// The account did not come back inside the grace.
    Expired {
        /// The last session that held control.
        session: String,
        /// The Computer the screen lives on.
        computer: Id,
        /// The Bot whose screen it is.
        bot: Id,
        /// The account whose control ended.
        controller: Id,
    },
}

impl ControlChange {
    /// The Computer whose screen changed hands.
    #[must_use]
    pub fn computer(&self) -> Id {
        match self {
            Self::Claimed { computer, .. }
            | Self::Released { computer, .. }
            | Self::Expired { computer, .. } => *computer,
        }
    }

    /// The Bot whose screen changed hands.
    #[must_use]
    pub fn bot(&self) -> Id {
        match self {
            Self::Claimed { bot, .. } | Self::Released { bot, .. } | Self::Expired { bot, .. } => {
                *bot
            }
        }
    }

    /// The session the change names.
    #[must_use]
    pub fn session(&self) -> &str {
        match self {
            Self::Claimed { session, .. }
            | Self::Released { session, .. }
            | Self::Expired { session, .. } => session,
        }
    }

    /// The account whose control changed.
    #[must_use]
    pub fn controller(&self) -> Id {
        match self {
            Self::Claimed { controller, .. }
            | Self::Released { controller, .. }
            | Self::Expired { controller, .. } => *controller,
        }
    }

    /// Whether the screen is controlled after this change.
    #[must_use]
    pub fn controlled(&self) -> bool {
        matches!(self, Self::Claimed { .. })
    }

    /// How the change is recorded: `claimed`, `released`, or `expired`.
    #[must_use]
    pub fn action(&self) -> &'static str {
        match self {
            Self::Claimed { .. } => "claimed",
            Self::Released { .. } => "released",
            Self::Expired { .. } => "expired",
        }
    }
}

/// Why the Space refused a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlRefusal {
    /// Another viewer of the same screen already holds it.
    Taken,
}

impl std::fmt::Display for ControlRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("another viewer is using this screen")
    }
}

/// Control that waits for its account to reconnect.
///
/// The state machine owns no timer; a caller that ends a controlling session
/// schedules the grace's end from this and asks [`Screens::expire`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlGrace {
    /// The Computer the screen lives on.
    pub computer: Id,
    /// The Bot whose screen it is.
    pub bot: Id,
    /// The session that held control when its viewer left.
    pub session: String,
    /// The account whose control waits.
    pub controller: Id,
}

/// What the Space holds of one screen, as a Computer must know it.
///
/// A screen is held from the claim until its release or the end of its grace.
/// While a session is connected it routes the screen's input; while the grace
/// runs no session does, but the screen still belongs to its User, so the
/// desktop serving it must stay up and the Bot's screen actions still pause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldScreen {
    /// The session that last held the screen.
    pub session: String,
    /// The Bot whose screen it is.
    pub bot: Id,
    /// Whether a connected session routes the screen's input right now; false
    /// while the account's reconnect grace runs.
    pub controlled: bool,
}

impl HeldScreen {
    /// Whether the screen waits for its account to reconnect.
    #[must_use]
    pub fn in_grace(&self) -> bool {
        !self.controlled
    }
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

/// One session the Space ended because it served a Bot no longer there.
pub struct EndedScreen {
    /// The session's name.
    pub session: String,
    /// The Computer it was on.
    pub computer: Id,
}

/// The sessions and the control one Bot's move ended.
#[derive(Default)]
pub struct EndedBotScreens {
    /// The sessions the Space ended.
    pub sessions: Vec<EndedScreen>,
    /// The control that ended with them, when a User held the screen.
    pub control: Option<EndedControl>,
}

/// A User's control that ended without the User's action.
pub struct EndedControl {
    /// The Computer whose screen it was.
    pub computer: Id,
    /// The last session that held control.
    pub session: String,
    /// The account that held it.
    pub controller: Id,
}

impl Screens {
    /// Opens a session for one viewer and returns its name and ends.
    ///
    /// A viewer of the account that holds a screen inside its reconnect grace
    /// takes control back as it opens: the account keeps what it had, and the
    /// new connection becomes the one the Space forwards input from.
    pub fn open(&self, computer: Id, bot: Id, account: Id) -> Viewer {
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

    /// Takes back the control one account left waiting inside its grace.
    ///
    /// The caller holds the screen's guard: the grace deadline is checked
    /// here, so a grace that already ended grants nothing, and a release that
    /// raced the reconnection is ordered before or after this step. Returns
    /// whether the session now routes its screen's input.
    pub fn inherit(&self, session: &str) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        let Inner {
            sessions, controls, ..
        } = &mut *inner;
        let Some(entry) = sessions.get(session) else {
            return false;
        };
        let (computer, bot, account) = (entry.computer, entry.bot, entry.account);
        let Some(control) = controls.get_mut(&(computer, bot)) else {
            return false;
        };
        let now = Instant::now();
        if control.account != account
            || control.session.is_some()
            || control.deadline.is_none_or(|deadline| now >= deadline)
        {
            return false;
        }
        control.session = Some(session.to_owned());
        control.last_session = session.to_owned();
        control.deadline = None;
        true
    }

    /// Returns whether one account holds one screen, connected or inside its
    /// reconnect grace.
    #[must_use]
    pub fn holds(&self, computer: Id, bot: Id, account: Id) -> bool {
        self.inner
            .lock()
            .map(|inner| {
                inner
                    .controls
                    .get(&(computer, bot))
                    .is_some_and(|control| control.account == account)
            })
            .unwrap_or(false)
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

    /// Returns what one session's claim would do, without changing the screen.
    ///
    /// The caller holds the screen's guard and persists what a claim records
    /// before it applies the change, so a store failure leaves the live lease
    /// as it was and a retry records exactly one transition.
    pub fn claim_intent(&self, session: &str) -> Result<ControlClaim, ControlRefusal> {
        let Ok(inner) = self.inner.lock() else {
            return Err(ControlRefusal::Taken);
        };
        let Some(entry) = inner.sessions.get(session) else {
            return Err(ControlRefusal::Taken);
        };
        match Self::claim_state_locked(&inner, session) {
            ClaimState::Free | ClaimState::Expired => {
                Ok(ControlClaim::Claimed(ControlChange::Claimed {
                    session: session.to_owned(),
                    computer: entry.computer,
                    bot: entry.bot,
                    controller: entry.account,
                }))
            }
            ClaimState::ThisSession | ClaimState::Waiting => Ok(ControlClaim::AlreadyHeld),
            ClaimState::OtherSession | ClaimState::OtherAccount => Err(ControlRefusal::Taken),
        }
    }

    /// Takes one session's screen for its account.
    ///
    /// A screen has one controller, and this session's account must be it: a
    /// second viewer — of the same account or another — is refused while a
    /// controller exists. Control an account left inside its grace is taken
    /// back without a new change of hands.
    pub fn claim(&self, session: &str) -> Result<ControlClaim, ControlRefusal> {
        let Ok(mut inner) = self.inner.lock() else {
            return Err(ControlRefusal::Taken);
        };
        let Some(entry) = inner.sessions.get(session) else {
            return Err(ControlRefusal::Taken);
        };
        let (computer, bot, account) = (entry.computer, entry.bot, entry.account);
        match Self::claim_state_locked(&inner, session) {
            ClaimState::Free | ClaimState::Expired => {
                inner.controls.insert(
                    (computer, bot),
                    Control {
                        account,
                        session: Some(session.to_owned()),
                        last_session: session.to_owned(),
                        deadline: None,
                    },
                );
                Ok(ControlClaim::Claimed(ControlChange::Claimed {
                    session: session.to_owned(),
                    computer,
                    bot,
                    controller: account,
                }))
            }
            ClaimState::ThisSession => Ok(ControlClaim::AlreadyHeld),
            ClaimState::Waiting => {
                // The session already open when its account's control lost
                // its viewer takes the waiting control back.
                if let Some(control) = inner.controls.get_mut(&(computer, bot)) {
                    control.session = Some(session.to_owned());
                    control.last_session = session.to_owned();
                    control.deadline = None;
                    Ok(ControlClaim::AlreadyHeld)
                } else {
                    Err(ControlRefusal::Taken)
                }
            }
            ClaimState::OtherSession | ClaimState::OtherAccount => Err(ControlRefusal::Taken),
        }
    }

    /// Returns what one claim finds of the screen one session shows.
    ///
    /// The grace a waiting control runs out while no timer noticed it is not a
    /// hold: a claim then takes the screen anew instead of reviving a control
    /// that already ended.
    fn claim_state_locked(inner: &Inner, session: &str) -> ClaimState {
        let Some(entry) = inner.sessions.get(session) else {
            return ClaimState::OtherSession;
        };
        let (computer, bot, account) = (entry.computer, entry.bot, entry.account);
        match inner.controls.get(&(computer, bot)) {
            None => ClaimState::Free,
            Some(control) if control.account == account => {
                if control.session.as_deref() == Some(session) {
                    ClaimState::ThisSession
                } else if control.session.is_some() {
                    ClaimState::OtherSession
                } else if control
                    .deadline
                    .is_some_and(|deadline| Instant::now() < deadline)
                {
                    ClaimState::Waiting
                } else {
                    ClaimState::Expired
                }
            }
            Some(_) => ClaimState::OtherAccount,
        }
    }

    /// Gives back the screen one session shows.
    ///
    /// Control belongs to the account, so any session of the controlling
    /// account may give it back. Returns the change to record when a control
    /// ended.
    pub fn release(&self, session: &str) -> Option<ControlChange> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.sessions.get(session)?;
        let (computer, bot, account) = (entry.computer, entry.bot, entry.account);
        inner.release_control(computer, bot, account)
    }

    /// Returns the change giving back the screen one session shows, without
    /// applying it.
    ///
    /// The caller holds the screen's guard and persists the change before it
    /// applies it.
    pub fn release_intent(&self, session: &str) -> Option<ControlChange> {
        let inner = self.inner.lock().ok()?;
        let entry = inner.sessions.get(session)?;
        inner.pending_release(entry.computer, entry.bot, entry.account)
    }

    /// Gives back control of one screen by the Bot whose screen it is.
    ///
    /// A terminal client releases the screen its account holds without a
    /// viewer's connection: an active control names the session the Space
    /// forwards input from, and a control inside its reconnect grace names the
    /// last session that held it. The viewer still connected learns that its
    /// control ended. Returns the change to record when a control ended.
    pub fn release_held(&self, computer: Id, bot: Id, account: Id) -> Option<ControlChange> {
        let mut inner = self.inner.lock().ok()?;
        let change = inner.release_control(computer, bot, account)?;
        if let Some(viewer) = inner.sessions.get(change.session()) {
            // A viewer that stopped reading is gone; the session is closed by
            // its own task.
            let _ = viewer.to_viewer.try_send(ScreenEvent::ControlReleased);
        }
        Some(change)
    }

    /// Returns the change giving back one screen's held control, without
    /// applying it.
    ///
    /// The caller holds the screen's guard and persists the change before it
    /// applies it.
    pub fn release_held_intent(&self, computer: Id, bot: Id, account: Id) -> Option<ControlChange> {
        self.inner
            .lock()
            .ok()?
            .pending_release(computer, bot, account)
    }

    /// Returns the guard ordering every control change of one screen.
    #[must_use]
    pub fn control_guard(&self, computer: Id, bot: Id) -> Arc<AsyncMutex<()>> {
        let mut inner = self.inner.lock().expect("the screen state is not poisoned");
        Arc::clone(
            inner
                .guards
                .entry((computer, bot))
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    /// Locks the ordering guard of one screen.
    ///
    /// A caller holds it from the state change through the Computer notice and
    /// whatever record the change writes, so the next change of that screen
    /// happens after this one's effect.
    pub async fn lock_control(&self, computer: Id, bot: Id) -> tokio::sync::OwnedMutexGuard<()> {
        self.control_guard(computer, bot).lock_owned().await
    }

    /// Locks the ordering guards of every screen one Bot's move ends.
    ///
    /// The guards are taken in a fixed order, so two moves or a claim cannot
    /// deadlock over the same screens.
    pub async fn lock_controls_for_bot(&self, bot: Id) -> Vec<tokio::sync::OwnedMutexGuard<()>> {
        let pairs = self.pairs_of_bot(bot);
        let mut guards = Vec::with_capacity(pairs.len());
        for (computer, held_bot) in pairs {
            guards.push(self.lock_control(computer, held_bot).await);
        }
        guards
    }

    /// Returns the screens one Bot's move can end, in a fixed order.
    fn pairs_of_bot(&self, bot: Id) -> Vec<(Id, Id)> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        let mut pairs: Vec<(Id, Id)> = inner
            .controls
            .keys()
            .filter(|(_, held_bot)| *held_bot == bot)
            .copied()
            .chain(
                inner
                    .sessions
                    .values()
                    .filter(|entry| entry.bot == bot)
                    .map(|entry| (entry.computer, entry.bot)),
            )
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// Whether a User holds one Bot's screen, or may reconnect to it inside
    /// the grace.
    ///
    /// The Bot's screen is the one its Computer gives it: while a control is
    /// held for the pair, the screen's keyboard and mouse belong to a User.
    #[must_use]
    pub fn controlled(&self, computer: Id, bot: Id) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.controls.contains_key(&(computer, bot)))
            .unwrap_or(false)
    }

    /// Whether one session's input reaches its screen right now.
    #[must_use]
    pub fn controls(&self, session: &str) -> bool {
        let Ok(inner) = self.inner.lock() else {
            return false;
        };
        let Some(entry) = inner.sessions.get(session) else {
            return false;
        };
        inner
            .controls
            .get(&(entry.computer, entry.bot))
            .is_some_and(|control| control.session.as_deref() == Some(session))
    }

    /// Returns the screens one Computer's User still holds, by Bot.
    ///
    /// The list holds both the screens a connected session routes input for
    /// and the screens waiting inside their reconnect grace: a Computer that
    /// reconnects lost the control state with its old channel, and this is
    /// what the Space tells it so the same desktop stays up and the same
    /// screen stays paused for its User.
    #[must_use]
    pub fn held_on(&self, computer: Id) -> Vec<HeldScreen> {
        self.inner
            .lock()
            .map(|inner| {
                inner
                    .controls
                    .iter()
                    .filter(|((held_computer, _), _)| *held_computer == computer)
                    .map(|((_, bot), control)| HeldScreen {
                        session: control.last_session.clone(),
                        bot: *bot,
                        controlled: control.session.is_some(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns every screen a User holds or may reconnect to, by Computer and
    /// Bot.
    ///
    /// A held screen is demand while its desktop exists: the worker running it
    /// must not stop, and the Computer must not reap its desktop.
    #[must_use]
    pub fn held(&self) -> Vec<(Id, Id)> {
        self.inner
            .lock()
            .map(|inner| inner.controls.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Returns what the Space holds of one screen, when it holds it at all.
    #[must_use]
    pub fn held_screen(&self, computer: Id, bot: Id) -> Option<HeldScreen> {
        let inner = self.inner.lock().ok()?;
        let control = inner.controls.get(&(computer, bot))?;
        Some(HeldScreen {
            session: control.last_session.clone(),
            bot,
            controlled: control.session.is_some(),
        })
    }

    /// Returns the Computer and Bot of one session's screen, while it exists.
    #[must_use]
    pub fn control_target(&self, session: &str) -> Option<(Id, Id)> {
        let inner = self.inner.lock().ok()?;
        let entry = inner.sessions.get(session)?;
        Some((entry.computer, entry.bot))
    }

    /// Returns when the control of one screen must end unless its account
    /// comes back, while the grace runs.
    #[must_use]
    pub fn grace_deadline(&self, computer: Id, bot: Id) -> Option<Instant> {
        self.inner
            .lock()
            .ok()?
            .controls
            .get(&(computer, bot))?
            .deadline
    }

    /// Ends control that its account did not come back for.
    ///
    /// `now` is the caller's clock, so the timer that called this decides
    /// whether the grace has passed; a viewer that reconnected cleared the
    /// deadline and leaves nothing to expire.
    pub fn expire(
        &self,
        computer: Id,
        bot: Id,
        controller: Id,
        now: Instant,
    ) -> Option<ControlChange> {
        let Ok(mut inner) = self.inner.lock() else {
            return None;
        };
        let change = Self::pending_expire(&inner, computer, bot, controller, now)?;
        inner.controls.remove(&(computer, bot));
        Some(change)
    }

    /// Returns the change ending one screen's grace, without applying it.
    ///
    /// The caller holds the screen's guard and persists the change before it
    /// applies it.
    pub fn expire_intent(
        &self,
        computer: Id,
        bot: Id,
        controller: Id,
        now: Instant,
    ) -> Option<ControlChange> {
        let inner = self.inner.lock().ok()?;
        Self::pending_expire(&inner, computer, bot, controller, now)
    }

    /// Returns the change ending one screen's grace, without applying it.
    fn pending_expire(
        inner: &Inner,
        computer: Id,
        bot: Id,
        controller: Id,
        now: Instant,
    ) -> Option<ControlChange> {
        let control = inner.controls.get(&(computer, bot))?;
        if control.account != controller || control.deadline.is_none_or(|deadline| now < deadline) {
            return None;
        }
        Some(ControlChange::Expired {
            session: control.last_session.clone(),
            computer,
            bot,
            controller,
        })
    }

    /// Ends a session and returns the Computer, Bot, and control it ended.
    pub fn close(&self, session: &str) -> Option<Closed> {
        let Ok(mut inner) = self.inner.lock() else {
            return None;
        };
        let entry = inner.sessions.remove(session)?;
        let mut grace = None;
        if let Some(control) = inner.controls.get_mut(&(entry.computer, entry.bot))
            && control.session.as_deref() == Some(session)
        {
            // The account keeps the screen while it reconnects: the deadline
            // is what a caller turns into the end of the grace.
            control.session = None;
            control.last_session = session.to_owned();
            control.deadline = Some(Instant::now() + self.grace());
            grace = Some(ControlGrace {
                computer: entry.computer,
                bot: entry.bot,
                session: session.to_owned(),
                controller: control.account,
            });
        }
        Some(Closed {
            computer: entry.computer,
            bot: entry.bot,
            grace,
        })
    }

    /// Pauses before a move orders one Bot's screens, when a test installed a
    /// pause.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn pause_move(&self, bot: Id) {
        pause_move(bot).await;
    }

    /// Ends every session for one Bot, and the control of its screen with
    /// them, telling each viewer why it ended.
    ///
    /// A Bot that moved to another Computer cannot be watched on the old one:
    /// its sessions end here rather than when a client happens to notice, and
    /// the control of the screen it left does not wait for an account that now
    /// watches another Computer.
    pub async fn close_for_bot(&self, bot: Id) -> EndedBotScreens {
        #[cfg(any(test, feature = "test-support"))]
        pause_move(bot).await;
        // The move's end of control is ordered with every claim or release of
        // the same screens: the Computer hears the ends in the order the Space
        // applied them.
        let _ordering = self.lock_controls_for_bot(bot).await;
        self.close_for_bot_locked(bot)
    }

    /// Ends every session and control for one Bot while their guards are held.
    ///
    /// The caller takes [`Screens::lock_controls_for_bot`] first and records
    /// what the end does before dropping them.
    pub(crate) fn close_for_bot_locked(&self, bot: Id) -> EndedBotScreens {
        let Ok(mut inner) = self.inner.lock() else {
            return EndedBotScreens::default();
        };
        let sessions: Vec<String> = inner
            .sessions
            .iter()
            .filter(|(_, entry)| entry.bot == bot)
            .map(|(session, _)| session.clone())
            .collect();
        let mut ended = EndedBotScreens::default();
        for session in sessions {
            let Some(entry) = inner.sessions.remove(&session) else {
                continue;
            };
            // The relay's own signal ends it even when its picture queue is
            // full; the event is a courtesy for a viewer still reading.
            let _ = entry.cancel.send(true);
            let _ = entry.to_viewer.try_send(ScreenEvent::Moved);
            if let Some(control) = inner.controls.remove(&(entry.computer, entry.bot))
                && ended.control.is_none()
            {
                ended.control = Some(EndedControl {
                    computer: entry.computer,
                    session: control.last_session,
                    controller: control.account,
                });
            }
            ended.sessions.push(EndedScreen {
                session,
                computer: entry.computer,
            });
        }
        // A screen can also wait for its account inside the grace while the
        // Bot moves: no session names it, so the sessions above miss it.
        let waiting: Vec<(Id, Id)> = inner
            .controls
            .keys()
            .filter(|(_, controlled_bot)| *controlled_bot == bot)
            .copied()
            .collect();
        for key in waiting {
            if let Some(control) = inner.controls.remove(&key)
                && ended.control.is_none()
            {
                ended.control = Some(EndedControl {
                    computer: key.0,
                    session: control.last_session,
                    controller: control.account,
                });
            }
        }
        ended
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

    /// Changes how long control survives its viewer's disconnect.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_grace(&self, grace: Duration) {
        self.grace
            .store(grace.as_millis() as u64, Ordering::Relaxed);
    }

    /// How long control survives its viewer's disconnect.
    fn grace(&self) -> Duration {
        Duration::from_millis(self.grace.load(Ordering::Relaxed))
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

/// A pause installed before one Bot's move locks its screens, for a
/// claim-versus-move test.
#[cfg(any(test, feature = "test-support"))]
type MovePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static MOVE_PAUSES: Mutex<Option<HashMap<Id, MovePause>>> = Mutex::new(None);

/// Installs a pause before a Bot's next move orders its screens; returns
/// (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_move_for_test(bot: Id) -> MovePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    MOVE_PAUSES
        .lock()
        .expect("move pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(bot, pause.clone());
    pause
}

/// Waits before one Bot's move, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_move(bot: Id) {
    let pause = MOVE_PAUSES
        .lock()
        .expect("move pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&bot));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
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

    use super::{
        CONTROL_GRACE, ControlChange, ControlClaim, ControlRefusal, HeldScreen, POINTER_INTERVAL,
        PointerThrottle, SCREEN_QUEUE, ScreenEvent, Screens, ViewerFrame,
    };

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
    fn a_viewer_takes_control_of_its_own_screen() {
        let screens = screens();
        let computer = Id::new();
        let bot = Id::new();
        let account = Id::new();
        let viewer = viewer(&screens, computer, bot, account);

        let claimed = screens.claim(&viewer.session).expect("the screen is free");
        assert_eq!(
            claimed,
            ControlClaim::Claimed(ControlChange::Claimed {
                session: viewer.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
        assert!(screens.controls(&viewer.session));
        // A second claim from the same session changes nothing.
        assert_eq!(
            screens.claim(&viewer.session),
            Ok(ControlClaim::AlreadyHeld)
        );
    }

    #[test]
    fn a_second_viewer_cannot_take_a_controlled_screen() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");

        // Another account's viewer, and the same account's second tab, are
        // both refused: a screen has one controller.
        for other in [Id::new(), account] {
            let second = viewer(&screens, computer, bot, other);
            assert_eq!(
                screens.claim(&second.session),
                Err(ControlRefusal::Taken),
                "a screen another viewer holds is refused"
            );
            assert!(!screens.controls(&second.session));
            assert_eq!(
                ControlRefusal::Taken.to_string(),
                "another viewer is using this screen"
            );
        }
    }

    #[test]
    fn giving_control_back_frees_the_screen_at_once() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");

        assert_eq!(
            screens.release(&first.session),
            Some(ControlChange::Released {
                session: first.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
        assert!(!screens.controls(&first.session));
        assert_eq!(screens.grace_deadline(computer, bot), None);

        // The screen is free for another account now.
        let other = viewer(&screens, computer, bot, Id::new());
        assert!(matches!(
            screens.claim(&other.session),
            Ok(ControlClaim::Claimed(_))
        ));
    }

    #[test]
    fn a_viewer_that_never_took_control_releases_nothing() {
        let screens = screens();
        let viewer = viewer(&screens, Id::new(), Id::new(), Id::new());
        assert_eq!(screens.release(&viewer.session), None);
    }

    #[test]
    fn control_waits_for_its_account_through_a_reconnect() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");

        let closed = screens.close(&first.session).expect("the session ends");
        let grace = closed
            .grace
            .expect("the controlling session starts a grace");
        assert_eq!(
            (grace.computer, grace.bot, grace.session),
            (computer, bot, first.session.clone())
        );
        assert!(!screens.controls(&first.session));
        assert!(screens.grace_deadline(computer, bot).is_some());

        // The same account reconnecting takes control back as its new
        // session opens: the serve path calls `inherit` under the guard.
        let second = viewer(&screens, computer, bot, account);
        assert!(second.inherited_control);
        assert!(screens.inherit(&second.session));
        assert!(screens.controls(&second.session));
        assert_eq!(screens.grace_deadline(computer, bot), None);
        // Its claim is not a new change of hands.
        assert_eq!(
            screens.claim(&second.session),
            Ok(ControlClaim::AlreadyHeld)
        );
    }

    #[test]
    fn control_ends_when_the_grace_passes() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");
        screens.close(&first.session).expect("the session ends");
        let deadline = screens
            .grace_deadline(computer, bot)
            .expect("the grace runs");

        // Before the deadline the control still waits.
        assert_eq!(
            screens.expire(computer, bot, account, deadline - Duration::from_millis(1)),
            None
        );
        // At the deadline it goes back to the Bots.
        assert_eq!(
            screens.expire(computer, bot, account, deadline),
            Some(ControlChange::Expired {
                session: first.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
        assert_eq!(screens.grace_deadline(computer, bot), None);
        // The account that waited gets nothing back.
        let later = viewer(&screens, computer, bot, account);
        assert!(!later.inherited_control);
        assert!(!screens.controls(&later.session));
    }

    #[test]
    fn a_different_account_cannot_inherit_a_waiting_control() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");
        screens.close(&first.session).expect("the session ends");

        let other = viewer(&screens, computer, bot, Id::new());
        assert!(!other.inherited_control);
        assert_eq!(
            screens.claim(&other.session),
            Err(ControlRefusal::Taken),
            "a control that waits for one account never passes to another"
        );

        // The account it waits for still gets it back.
        let same = viewer(&screens, computer, bot, account);
        assert!(same.inherited_control);
        assert!(screens.inherit(&same.session));
    }

    #[test]
    fn a_grace_that_already_ended_grants_no_inheritance() {
        let screens = screens();
        screens.set_grace(Duration::ZERO);
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");
        screens.close(&first.session).expect("the session ends");

        // The timer has not run, but the deadline has passed: the reconnection
        // must not revive the control.
        let second = viewer(&screens, computer, bot, account);
        assert!(second.inherited_control);
        assert!(!screens.inherit(&second.session));
        assert!(!screens.controls(&second.session));
        assert_eq!(
            screens.expire(computer, bot, account, std::time::Instant::now()),
            Some(ControlChange::Expired {
                session: first.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
    }

    #[test]
    fn a_waiting_control_can_be_given_back_by_an_account_session() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");
        screens.close(&first.session).expect("the session ends");

        // A viewer that opens later inherits the control, then gives it back.
        let second = viewer(&screens, computer, bot, account);
        assert!(screens.inherit(&second.session));
        assert_eq!(
            screens.release(&second.session),
            Some(ControlChange::Released {
                session: second.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
        assert_eq!(screens.grace_deadline(computer, bot), None);
    }

    #[test]
    fn a_command_gives_back_the_control_the_bot_names() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let mut viewer = viewer(&screens, computer, bot, account);
        screens.claim(&viewer.session).expect("the screen is free");

        // Another account, and a screen this one does not hold, release
        // nothing.
        assert_eq!(screens.release_held(computer, bot, Id::new()), None);
        assert_eq!(screens.release_held(computer, Id::new(), account), None);

        assert_eq!(
            screens.release_held(computer, bot, account),
            Some(ControlChange::Released {
                session: viewer.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
        // The connected viewer learns that its control ended.
        assert_eq!(
            viewer.to_viewer.try_recv(),
            Ok(ScreenEvent::ControlReleased)
        );
        assert_eq!(screens.grace_deadline(computer, bot), None);
    }

    #[test]
    fn a_command_gives_back_a_control_waiting_inside_the_grace() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");
        screens.close(&first.session).expect("the session ends");

        assert_eq!(
            screens.release_held(computer, bot, account),
            Some(ControlChange::Released {
                session: first.session.clone(),
                computer,
                bot,
                controller: account,
            })
        );
        assert_eq!(screens.grace_deadline(computer, bot), None);
        // A control that ended this way has nothing left to expire.
        assert_eq!(
            screens.expire(computer, bot, account, Instant::now() + CONTROL_GRACE),
            None
        );
    }

    #[test]
    fn a_computer_that_reconnects_is_told_which_screens_a_user_holds() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");
        assert_eq!(
            screens.held_on(computer),
            vec![HeldScreen {
                session: first.session.clone(),
                bot,
                controlled: true,
            }]
        );
        assert!(screens.held_on(Id::new()).is_empty());

        // A screen waiting inside its grace is still held: it has no connected
        // session, but the Computer must keep its desktop up for the account.
        screens.close(&first.session).expect("the session ends");
        assert_eq!(
            screens.held_on(computer),
            vec![HeldScreen {
                session: first.session.clone(),
                bot,
                controlled: false,
            }]
        );
        assert!(
            screens
                .held_screen(computer, bot)
                .is_some_and(|held| held.in_grace())
        );
    }

    #[tokio::test]
    async fn a_bot_that_moves_ends_its_sessions_and_control() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        let second = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");

        let ended = screens.close_for_bot(bot).await;
        assert_eq!(ended.sessions.len(), 2);
        assert!(
            ended
                .sessions
                .iter()
                .all(|entry| entry.computer == computer)
        );
        let control = ended.control.expect("the control ended with the screen");
        assert_eq!(
            (control.computer, control.session, control.controller),
            (computer, first.session.clone(), account)
        );
        assert!(!screens.controls(&second.session));
        assert_eq!(screens.grace_deadline(computer, bot), None);
        assert!(screens.watched_bots().is_empty());
    }

    #[test]
    fn the_grace_is_two_minutes_by_default() {
        assert_eq!(CONTROL_GRACE, Duration::from_secs(120));
        assert_eq!(POINTER_INTERVAL, Duration::from_micros(16_667));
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
    fn a_planned_change_holds_nothing_until_it_is_applied() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let controller = viewer(&screens, computer, bot, account);

        // A claim's plan names the change without taking the screen.
        let intent = screens
            .claim_intent(&controller.session)
            .expect("the screen is free");
        assert!(matches!(intent, ControlClaim::Claimed(_)));
        assert!(
            !screens.controlled(computer, bot),
            "a store failure before the plan applies leaves the screen free"
        );
        assert_eq!(
            screens
                .claim(&controller.session)
                .expect("the plan applies"),
            intent,
            "applying the plan makes the change it named"
        );

        // A release's plan names the change without giving the screen back.
        let intent = screens
            .release_intent(&controller.session)
            .expect("the screen is held");
        assert!(
            screens.controlled(computer, bot),
            "a store failure before the plan applies leaves the screen held"
        );
        assert_eq!(screens.release(&controller.session), Some(intent));

        // An expired grace's plan works the same way.
        let waiting = viewer(&screens, computer, bot, account);
        screens.claim(&waiting.session).expect("the screen is free");
        screens.close(&waiting.session).expect("the session ends");
        let deadline = screens
            .grace_deadline(computer, bot)
            .expect("the grace runs");
        let intent = screens
            .expire_intent(computer, bot, account, deadline)
            .expect("the grace ended");
        assert!(
            screens.controlled(computer, bot),
            "a store failure before the plan applies keeps the control"
        );
        assert_eq!(
            screens.expire(computer, bot, account, deadline),
            Some(intent)
        );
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
