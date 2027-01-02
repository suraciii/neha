//! Who holds one screen's keyboard and mouse, and what a change settles.
//!
//! Control belongs to a User's account rather than to one connection. This
//! module owns the live lease, its reconnect grace, the record and Computer
//! notices that settle a change, and the runs a released screen resumes.
//!
//! Every change of one screen and the Computer notice it sends happen under
//! the same ordering guard. The record takes a planned change before the live
//! lease moves, and the Bot wakes only after the record holds its resume.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::{Author, ControlAnswer, EventDraft, EventKind, RunResumeReason, RunWaitReason};
use neha_computer::channel::HostFrame;
use serde_json::json;
use tokio::sync::Mutex as AsyncMutex;

use crate::screens::{Closed, Inner, ScreenEvent, ScreenHost, Screens};
use neha_record::state::{AFTER_CONTROL_NOTE, StateCollections as _};
use neha_record_sql::store::{AppendRequest, ProjectedStore, StoreError};

/// How long control survives its viewer's disconnect: two minutes.
///
/// Long enough for a network drop to recover while its User is on a sign-in
/// page, short enough that a closed laptop gives the screen back.
pub const CONTROL_GRACE: Duration = Duration::from_secs(120);

/// One screen's keyboard and mouse, while an account holds them or may
/// reconnect to them.
pub(super) struct Control {
    shared: bool,
    /// The account holding control.
    pub(super) account: Id,
    /// The session whose input the Space forwards, while its connection lives.
    pub(super) session: Option<String>,
    /// The last session that held control, named in the report of its end.
    pub(super) last_session: String,
    /// When the reconnect grace ends, while no session holds control.
    pub(super) deadline: Option<Instant>,
}

/// What one session's claim finds of the screen it wants.
enum ClaimState {
    /// Nobody holds the screen.
    Free,
    /// This session already routes the screen's input.
    ThisSession,
    /// Another session of the same account holds it; claiming takes the live
    /// lease over from it.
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
    /// The session took over the live lease another session of its account
    /// held on the same screen, without a new control change in the record.
    TakenOver {
        /// The session that routed the screen's input before this claim.
        previous: String,
    },
    /// The account's control of other Bots on the same shared Computer ends
    /// before this screen's claim applies. The caller records and applies
    /// each release, then the claim of this screen in `target`.
    Migrated {
        /// The changes ending the other Bots' controls, in a fixed order.
        releases: Vec<ControlChange>,
        /// What the claim does to the screen this session shows.
        target: Box<ControlClaim>,
    },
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
    /// Another account holds the screen, or controls another Bot on the same
    /// shared Computer.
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

/// One session the Space ended because it served a Bot no longer there.
pub struct EndedScreen {
    /// The session's name.
    pub session: String,
    /// The Computer it was on.
    pub computer: Id,
}

/// The sessions and the control one Bot's end closed.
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

    /// Drops a control-only session once its lease ends or moves away.
    fn remove_control_only_session(&mut self, session: &str) {
        if self
            .sessions
            .get(session)
            .is_some_and(|entry| entry.control_only)
        {
            self.sessions.remove(session);
        }
    }

    /// Takes back the control a screen's account holds.
    ///
    /// One implementation for both ways a control ends by the User's choice:
    /// a viewer's release and a command that releases the screen by name.
    fn release_control(&mut self, computer: Id, bot: Id, account: Id) -> Option<ControlChange> {
        let change = self.pending_release(computer, bot, account)?;
        self.controls.remove(&(computer, bot));
        self.remove_control_only_session(change.session());
        Some(change)
    }

    /// The changes ending one account's controls of other Bots on a shared
    /// Computer, when a claim takes that Computer's screen over.
    ///
    /// A shared Local Computer has one keyboard and mouse: a User claiming
    /// another Bot's screen moves the account's control to it. Another
    /// account's control of the Computer still refuses the claim.
    fn migration_releases(
        &self,
        computer: Id,
        bot: Id,
        account: Id,
        shared: bool,
    ) -> Result<Vec<ControlChange>, ControlRefusal> {
        if !shared {
            return Ok(Vec::new());
        }
        let mut releases = Vec::new();
        for (&(machine, held_bot), control) in &self.controls {
            if machine != computer || held_bot == bot {
                continue;
            }
            if control.account != account {
                return Err(ControlRefusal::Taken);
            }
            releases.push(ControlChange::Released {
                session: control
                    .session
                    .clone()
                    .unwrap_or_else(|| control.last_session.clone()),
                computer: machine,
                bot: held_bot,
                controller: control.account,
            });
        }
        releases.sort_by_key(|change| (change.computer(), change.bot()));
        Ok(releases)
    }
}

/// Wraps one screen's claim in the releases that move a shared Computer's
/// control to it.
fn merge_migration(releases: Vec<ControlChange>, target: ControlClaim) -> ControlClaim {
    if releases.is_empty() {
        target
    } else {
        ControlClaim::Migrated {
            releases,
            target: Box::new(target),
        }
    }
}

impl Screens {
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
        let now = self.clock.monotonic_now();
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

    /// Returns the account holding one screen, live or inside its grace.
    #[must_use]
    pub(crate) fn controller(&self, computer: Id, bot: Id) -> Option<Id> {
        self.inner
            .lock()
            .ok()?
            .controls
            .get(&(computer, bot))
            .map(|control| control.account)
    }

    /// Returns whether one account holds any screen of one Computer.
    ///
    /// A shared Local Computer has one desktop: an account controlling another
    /// Bot's screen already holds the machine's keyboard and mouse.
    #[must_use]
    pub(crate) fn controls_computer(&self, computer: Id, account: Id) -> bool {
        self.inner
            .lock()
            .map(|inner| {
                inner.controls.iter().any(|(&(machine, _), control)| {
                    machine == computer && control.account == account
                })
            })
            .unwrap_or(false)
    }

    /// Returns the Bot whose screen `account` holds on `computer`, preferring
    /// `bot` and falling back to any other Bot on a shared Local Computer.
    #[must_use]
    pub(crate) fn held_bot_for(
        &self,
        computer: Id,
        bot: Id,
        account: Id,
        shared: bool,
    ) -> Option<Id> {
        let inner = self.inner.lock().ok()?;
        if inner
            .controls
            .get(&(computer, bot))
            .is_some_and(|control| control.account == account)
        {
            return Some(bot);
        }
        if !shared {
            return None;
        }
        inner
            .controls
            .iter()
            .filter(|((machine, _), control)| *machine == computer && control.account == account)
            .map(|((_, held_bot), _)| *held_bot)
            .min()
    }

    /// Returns whether any account holds any screen of one Computer.
    #[must_use]
    pub(crate) fn computer_held(&self, computer: Id) -> bool {
        self.inner
            .lock()
            .map(|inner| {
                inner
                    .controls
                    .keys()
                    .any(|(machine, _)| *machine == computer)
            })
            .unwrap_or(false)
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
        let (computer, bot, account) = (entry.computer, entry.bot, entry.account);
        let releases = inner.migration_releases(computer, bot, account, entry.shared)?;
        let target = match Self::claim_state_locked(&inner, session, self.clock.monotonic_now()) {
            ClaimState::Free | ClaimState::Expired => {
                ControlClaim::Claimed(ControlChange::Claimed {
                    session: session.to_owned(),
                    computer,
                    bot,
                    controller: account,
                })
            }
            ClaimState::ThisSession | ClaimState::Waiting => ControlClaim::AlreadyHeld,
            ClaimState::OtherSession => {
                let previous = inner
                    .controls
                    .get(&(computer, bot))
                    .and_then(|control| control.session.clone())
                    .ok_or(ControlRefusal::Taken)?;
                ControlClaim::TakenOver { previous }
            }
            ClaimState::OtherAccount => return Err(ControlRefusal::Taken),
        };
        Ok(merge_migration(releases, target))
    }

    /// Takes one session's screen for its account.
    ///
    /// A screen has one controller, and this session's account must be it: a
    /// second viewer of the same account takes the live lease over, while
    /// another account is refused while a controller exists. On a shared
    /// Computer, control of another Bot of the same account moves here; an
    /// account's control of that Computer is refused to another account.
    /// Control an account left inside its grace is taken back without a new
    /// change of hands.
    pub fn claim(&self, session: &str) -> Result<ControlClaim, ControlRefusal> {
        let Ok(mut inner) = self.inner.lock() else {
            return Err(ControlRefusal::Taken);
        };
        let Some(entry) = inner.sessions.get(session) else {
            return Err(ControlRefusal::Taken);
        };
        let (computer, bot, account) = (entry.computer, entry.bot, entry.account);
        let shared = entry.shared;
        let releases = inner.migration_releases(computer, bot, account, shared)?;
        let target = match Self::claim_state_locked(&inner, session, self.clock.monotonic_now()) {
            ClaimState::Free | ClaimState::Expired => {
                inner.controls.insert(
                    (computer, bot),
                    Control {
                        shared,
                        account,
                        session: Some(session.to_owned()),
                        last_session: session.to_owned(),
                        deadline: None,
                    },
                );
                ControlClaim::Claimed(ControlChange::Claimed {
                    session: session.to_owned(),
                    computer,
                    bot,
                    controller: account,
                })
            }
            ClaimState::ThisSession => ControlClaim::AlreadyHeld,
            ClaimState::Waiting => {
                // The session already open when its account's control lost
                // its viewer takes the waiting control back.
                if let Some(control) = inner.controls.get_mut(&(computer, bot)) {
                    control.session = Some(session.to_owned());
                    control.last_session = session.to_owned();
                    control.deadline = None;
                    ControlClaim::AlreadyHeld
                } else {
                    return Err(ControlRefusal::Taken);
                }
            }
            ClaimState::OtherSession => {
                let Some(control) = inner.controls.get_mut(&(computer, bot)) else {
                    return Err(ControlRefusal::Taken);
                };
                let Some(previous) = control.session.clone() else {
                    return Err(ControlRefusal::Taken);
                };
                // The same account's new session takes the live lease over:
                // the record and the generation stay as they are, and the
                // lease now routes input from the new session.
                control.session = Some(session.to_owned());
                control.last_session = session.to_owned();
                control.deadline = None;
                inner.remove_control_only_session(&previous);
                ControlClaim::TakenOver { previous }
            }
            ClaimState::OtherAccount => return Err(ControlRefusal::Taken),
        };
        for change in &releases {
            if let ControlChange::Released {
                session: released_session,
                computer,
                bot,
                ..
            } = change
            {
                inner.controls.remove(&(*computer, *bot));
                inner.remove_control_only_session(released_session);
            }
        }
        Ok(merge_migration(releases, target))
    }

    /// Returns what one claim finds of the screen one session shows.
    ///
    /// The grace a waiting control runs out while no timer noticed it is not a
    /// hold: a claim then takes the screen anew instead of reviving a control
    /// that already ended.
    fn claim_state_locked(inner: &Inner, session: &str, now: Instant) -> ClaimState {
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
                } else if control.deadline.is_some_and(|deadline| now < deadline) {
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
        let control = inner.controls.get(&(entry.computer, entry.bot))?;
        // Only the session that routes the screen's input gives control back
        // through its own release: a session another one replaced must not
        // unlock the control that took over from it.
        if control.account != entry.account || control.session.as_deref() != Some(session) {
            return None;
        }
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
            let _ = viewer.control_tx.send(ScreenEvent::ControlReleased);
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

    fn scope_guard(&self, key: (Id, Option<Id>)) -> Arc<AsyncMutex<()>> {
        let mut inner = self.inner.lock().expect("the screen state is not poisoned");
        inner.guards.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = inner.guards.get(&key).and_then(std::sync::Weak::upgrade) {
            return existing;
        }
        let guard = Arc::new(AsyncMutex::new(()));
        inner.guards.insert(key, Arc::downgrade(&guard));
        guard
    }

    /// Locks the ordering guard of one screen.
    ///
    /// A caller holds it from the state change through the Computer notice and
    /// whatever record the change writes, so the next change of that screen
    /// happens after this one's effect.
    ///
    /// # Errors
    ///
    /// Returns [`neha_record::state::StatePoisoned`] when the Hot state cannot be
    /// read. The Space is already closing then: no key is fabricated and no
    /// caller may act on ownership the projection can no longer vouch for.
    pub async fn lock_control(
        &self,
        computer: Id,
        bot: Id,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, neha_record::state::StatePoisoned> {
        // The read guard ends with this statement, before the async lock: the
        // key is read from the projection, never guessed.
        let key = self.state.read()?.screen_key(computer, bot);
        Ok(self.scope_guard(key).lock_owned().await)
    }

    /// Returns the screens a claim of one session must hold ordered with its
    /// own: its screen and, on a shared Computer, every screen whose control
    /// it may move to it.
    pub(crate) fn claim_lock_pairs(&self, session: &str) -> Vec<(Id, Id)> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        let Some(entry) = inner.sessions.get(session) else {
            return Vec::new();
        };
        let (computer, bot) = (entry.computer, entry.bot);
        let mut pairs = vec![(computer, bot)];
        if entry.shared {
            pairs.extend(
                inner
                    .controls
                    .keys()
                    .filter(|(held, other)| *held == computer && *other != bot)
                    .copied(),
            );
        }
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// Locks the ordering guards of a set of screens in a fixed order.
    ///
    /// Two claims that move a shared Computer's control in opposite directions
    /// take the same guards in the same order, so neither can wait on the
    /// other.
    ///
    /// # Errors
    ///
    /// Returns [`neha_record::state::StatePoisoned`] when the Hot state cannot be
    /// read; the guards taken before the failure are dropped.
    pub(crate) async fn lock_screen_pairs(
        &self,
        pairs: &[(Id, Id)],
    ) -> Result<Vec<tokio::sync::OwnedMutexGuard<()>>, neha_record::state::StatePoisoned> {
        let mut keys = Vec::with_capacity(pairs.len());
        for &(computer, bot) in pairs {
            keys.push(self.state.read()?.screen_key(computer, bot));
        }
        keys.sort_unstable();
        keys.dedup();
        let mut guards = Vec::with_capacity(keys.len());
        for key in keys {
            guards.push(self.scope_guard(key).lock_owned().await);
        }
        Ok(guards)
    }

    /// Locks the ordering guards of every screen one Bot's move ends.
    ///
    /// The guards are taken in a fixed order, so two moves or a claim cannot
    /// deadlock over the same screens.
    ///
    /// # Errors
    ///
    /// Returns [`neha_record::state::StatePoisoned`] when the Hot state cannot be
    /// read; the guards taken before the failure are dropped.
    pub async fn lock_controls_for_bot(
        &self,
        bot: Id,
    ) -> Result<Vec<tokio::sync::OwnedMutexGuard<()>>, neha_record::state::StatePoisoned> {
        let pairs = self.pairs_of_bot(bot);
        let mut guards = Vec::with_capacity(pairs.len());
        for (computer, held_bot) in pairs {
            guards.push(self.lock_control(computer, held_bot).await?);
        }
        Ok(guards)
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
        self.blocks_action(computer, bot, true)
    }

    /// A Local lease pauses desktop actions across Bots. Hosted leases keep
    /// the existing per-Bot handoff for all Computer work.
    pub(crate) fn blocks_action(&self, computer: Id, bot: Id, desktop_action: bool) -> bool {
        self.inner
            .lock()
            .expect("control state")
            .controls
            .iter()
            .any(|(&(machine, held_bot), lease)| {
                machine == computer
                    && if lease.shared {
                        desktop_action
                    } else {
                        held_bot == bot
                    }
            })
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
        inner.remove_control_only_session(change.session());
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
            control.deadline = Some(self.clock.monotonic_now() + self.grace());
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
        let Ok(_ordering) = self.lock_controls_for_bot(bot).await else {
            // The Space is closing: there is no screen state left to end.
            return EndedBotScreens::default();
        };
        self.close_for_bot_locked(bot)
    }

    /// Inspects the sessions and control a Bot's end will close, without
    /// ending them. The caller holds the control guards and the Computer
    /// assignment lock, so the inspected set cannot gain a viewer before it
    /// commits the end.
    pub(crate) fn inspect_for_bot_locked(&self, bot: Id) -> EndedBotScreens {
        let Ok(inner) = self.inner.lock() else {
            return EndedBotScreens::default();
        };
        let sessions = inner
            .sessions
            .iter()
            .filter(|(_, entry)| entry.bot == bot)
            .map(|(session, entry)| EndedScreen {
                session: session.clone(),
                computer: entry.computer,
            })
            .collect::<Vec<_>>();
        let mut control = sessions.iter().find_map(|screen| {
            inner
                .controls
                .get(&(screen.computer, bot))
                .map(|held| EndedControl {
                    computer: screen.computer,
                    session: held.last_session.clone(),
                    controller: held.account,
                })
        });
        if control.is_none() {
            let mut waiting = inner
                .controls
                .keys()
                .filter(|(_, controlled_bot)| *controlled_bot == bot)
                .copied()
                .collect::<Vec<_>>();
            waiting.sort_unstable();
            control = waiting.into_iter().next().map(|(computer, _)| {
                let held = &inner.controls[&(computer, bot)];
                EndedControl {
                    computer,
                    session: held.last_session.clone(),
                    controller: held.account,
                }
            });
        }
        EndedBotScreens { sessions, control }
    }

    /// Ends every session and control for one Bot while their guards are held.
    ///
    /// The caller takes [`Screens::lock_controls_for_bot`] first and records
    /// what the end does before dropping them.
    pub(crate) fn close_for_bot_locked(&self, bot: Id) -> EndedBotScreens {
        let ended = self.inspect_for_bot_locked(bot);
        let Ok(mut inner) = self.inner.lock() else {
            return ended;
        };
        for screen in &ended.sessions {
            if let Some(entry) = inner.sessions.remove(&screen.session) {
                // The relay's own signal ends it even when its picture queue is
                // full; the event is a courtesy for a viewer still reading.
                let _ = entry.cancel.send(true);
                let _ = entry.control_tx.send(ScreenEvent::Moved);
            }
            inner.controls.remove(&(screen.computer, bot));
        }
        let waiting: Vec<(Id, Id)> = inner
            .controls
            .keys()
            .filter(|(_, controlled_bot)| *controlled_bot == bot)
            .copied()
            .collect();
        for key in waiting {
            inner.controls.remove(&key);
        }
        inner.run_leases.retain(|_, holder| holder.bot != bot);
        ended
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
}

#[cfg(any(test, feature = "test-support"))]
static MOVE_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause before a Bot's next move orders its screens.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_move_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    MOVE_PAUSES.arm(bot)
}

/// Waits before one Bot's move, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_move(bot: Id) {
    MOVE_PAUSES.hit(&bot).await;
}

/// The record event that ends one run's wait and lets it continue.
pub(crate) fn run_resumed_draft(
    run: &neha_record::state::RunView,
    reason: RunResumeReason,
    instruction: &str,
) -> EventDraft {
    EventDraft::new(
        EventKind::RunResumed,
        Author::Bot(run.bot),
        json!({"run": run.id, "reason": reason, "instruction": instruction}),
    )
    .acting(run.acting)
}

/// The resume event for a run whose wait for control just ended, or `None`
/// when its wait is not one a release ends.
///
/// A wait a takeover acceptance turned into a wait for control ends as the
/// accepted takeover, which names the sentence it reads; any other wait for
/// control ends as the screen's User finishing with it.
fn control_resume_draft(run: &neha_record::state::RunView) -> Option<EventDraft> {
    let wait = run.waiting.as_ref()?;
    if wait.reason != RunWaitReason::Control {
        return None;
    }
    let reason = if wait.answer == Some(ControlAnswer::TakeControl) {
        RunResumeReason::ControlRequestAccepted
    } else {
        RunResumeReason::Control
    };
    Some(run_resumed_draft(run, reason, AFTER_CONTROL_NOTE))
}

/// The drafts that resume the runs waiting on one released screen.
///
/// Only the runs whose wait is for control resume; a run waiting for an answer
/// keeps its request. Any bound Board Task transition is derived atomically at
/// commit time by the Board commit policy reactor.
pub(crate) fn control_resume_drafts(
    state: neha_record::state::StateRef<'_>,
    computer: Id,
    bot: Id,
) -> Result<Vec<EventDraft>, StoreError> {
    let waiting = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        state.runs_waiting_for_control(computer, bot)
    };
    let mut drafts = Vec::new();
    for run in &waiting {
        let Some(resumed) = control_resume_draft(run) else {
            continue;
        };
        drafts.push(resumed);
    }
    Ok(drafts)
}

/// The drafts that turn the takeover requests one User accepted on a screen
/// into waits for that screen, when their claim took it.
pub(crate) fn claim_takeover_drafts(
    state: neha_record::state::StateRef<'_>,
    computer: Id,
    bot: Id,
    user: Id,
) -> Vec<EventDraft> {
    let Ok(state) = state.read() else {
        return Vec::new();
    };
    state
        .accepted_takeovers(computer, bot, user)
        .iter()
        .map(|run| {
            let request = run.waiting.as_ref().and_then(|wait| wait.request);
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(user),
                json!({
                    "run": run.id,
                    "reason": neha::record::RunWaitReason::Control,
                    "answer": neha::record::ControlAnswer::TakeControl,
                    "request": request,
                }),
            )
            .acting(user)
        })
        .collect()
}

pub(crate) fn resumed_bots(drafts: &[EventDraft]) -> Vec<Id> {
    let mut bots = drafts
        .iter()
        .filter_map(|draft| match (draft.kind, draft.author) {
            (EventKind::RunResumed, Author::Bot(bot)) => Some(bot),
            _ => None,
        })
        .collect::<Vec<_>>();
    bots.sort_unstable();
    bots.dedup();
    bots
}

/// What the pump's free-screen resume needs from the Space.
///
/// The run's pump builds this after the run stands aside: the projection
/// that names the wait's screen, the screens that order its changes, and
/// the record and event stream its resume goes through. A release reaches
/// the same wait through its own command context.
pub(crate) struct ControlResume<'a> {
    pub(crate) state: neha_record::state::StateRef<'a>,
    pub(crate) screens: &'a Screens,
    pub(crate) store: &'a ProjectedStore,
}

/// Resumes the runs whose wait for control one freed screen ends, and
/// returns the Bot to wake.
///
/// The run keeps the Computer it started on, and the wait it just recorded
/// names that Computer only through the run: a move must not make this check
/// look at the screen the Bot went to. The Bot's current assignment is the
/// fallback for a record that pinned no Computer.
///
/// From the control check through the commit the settlement holds the screen's
/// guard: a release or claim that races the run's wait is ordered before or
/// after it, so two of them can never append two resumes for one wait. The
/// projected store publishes only after a successful commit; an append that
/// fails wakes nothing.
///
/// A transient store failure is retried a bounded number of times with a short
/// backoff. The ordering guard is dropped while waiting, and every attempt
/// re-reads the wait under a fresh guard, so a concurrent release or claim
/// still records one resume. If every attempt fails the wait stays in the
/// record: a later release, claim, or Space restart resumes it.
pub(crate) async fn resume_if_free(resume: ControlResume<'_>, run: Id) -> Option<Vec<Id>> {
    let (bot, computer) = {
        let state = resume.state.read().ok()?;
        let view = state.runs.get(&run)?;
        let computer = view
            .computer
            .or_else(|| state.bots.get(&view.bot).map(|bot| bot.computer))?;
        (view.bot, computer)
    };
    #[cfg(any(test, feature = "test-support"))]
    pause_resume_free(bot).await;
    let mut remaining = RESUME_FREE_ATTEMPTS;
    let mut waits = resume_free_waits();
    loop {
        let Ok(ordering) = resume.screens.lock_control(computer, bot).await else {
            // The Space is closing: a poisoned projection cannot decide whether
            // the screen is free, so nothing is resumed.
            return None;
        };
        if resume.screens.controlled(computer, bot) {
            return None;
        }
        let drafts = match control_resume_drafts(resume.state, computer, bot) {
            Ok(drafts) => drafts,
            Err(error) => {
                drop(ordering);
                remaining = remaining.saturating_sub(1);
                if remaining == 0 {
                    tracing::warn!(
                        target: "neha::screens",
                        event = "screen.resume_failed",
                        error = %error,
                        "cannot read a waiting run's state; the wait stays in the record"
                    );
                    return None;
                }
                tracing::warn!(
                    target: "neha::screens",
                    event = "screen.resume_retrying",
                    error = %error,
                    "cannot read a waiting run's state; retrying"
                );
                let wait = waits.next().unwrap_or(RESUME_FREE_MAX_BACKOFF);
                resume
                    .screens
                    .clock()
                    .sleep(resume.screens.scale_resume_free_wait(wait))
                    .await;
                continue;
            }
        };
        if drafts.is_empty() {
            return None;
        }
        let bots = resumed_bots(&drafts);
        match resume
            .store
            .append(AppendRequest::new(
                Id::new(),
                format!("run.resume:{bot}"),
                drafts,
            ))
            .await
        {
            Ok(_) => {
                drop(ordering);
                return Some(bots);
            }
            Err(error) => {
                drop(ordering);
                remaining = remaining.saturating_sub(1);
                if remaining == 0 {
                    tracing::warn!(
                        target: "neha::screens",
                        event = "screen.resume_failed",
                        error = %error,
                        "cannot record a run's resume; the wait stays in the record"
                    );
                    return None;
                }
                tracing::warn!(
                    target: "neha::screens",
                    event = "screen.resume_retrying",
                    error = %error,
                    "cannot record a run's resume; retrying"
                );
                let wait = waits.next().unwrap_or(RESUME_FREE_MAX_BACKOFF);
                resume
                    .screens
                    .clock()
                    .sleep(resume.screens.scale_resume_free_wait(wait))
                    .await;
            }
        }
    }
}

/// How many times a free-screen resume retries a failed plan or append.
const RESUME_FREE_ATTEMPTS: usize = 5;
/// The first retry wait for a free-screen resume.
const RESUME_FREE_BACKOFF: Duration = Duration::from_millis(250);
/// The longest retry wait for a free-screen resume.
const RESUME_FREE_MAX_BACKOFF: Duration = Duration::from_secs(2);

/// The waits between attempts, doubling up to [`RESUME_FREE_MAX_BACKOFF`].
///
/// Four waits of 250ms, 500ms, 1s and 2s total 3.75s, which covers a transient
/// database switch while still reaching the 2s cap.
fn resume_free_waits() -> impl Iterator<Item = Duration> {
    let mut backoff = RESUME_FREE_BACKOFF;
    (1..RESUME_FREE_ATTEMPTS).map(move |_| {
        let wait = backoff;
        backoff = backoff.saturating_mul(2).min(RESUME_FREE_MAX_BACKOFF);
        wait
    })
}

/// Ends one screen session, and starts the grace over the control it held.
///
/// The state machine owns no timer: the Space waits out the grace in
/// [`wait_out_grace`], so a screen whose User never comes back goes to its
/// Bots without any other request arriving.
pub(crate) async fn end_session<S: ScreenHost + 'static>(server: &Arc<S>, session: &str) {
    let Some((computer, bot)) = server.screens().control_target(session) else {
        return;
    };
    if server.state().read().is_err() {
        // The Space is closing: drop the registration without reading the
        // poisoned projection or starting a grace nobody can serve.
        let _ = server.screens().close(session);
        return;
    }
    let Ok(ordering) = server.screens().lock_control(computer, bot).await else {
        // The Space is closing: drop the registration without starting a
        // grace nobody can serve.
        let _ = server.screens().close(session);
        return;
    };
    let Some(closed) = server.screens().close(session) else {
        return;
    };
    let grace = closed.grace.inspect(|grace| {
        // The control the session held waits for its account: the Computer is
        // told the screen is held, so its desktop stays up through the grace.
        notify_control_grace(
            server.links(),
            server.state(),
            grace.computer,
            &grace.session,
            grace.bot,
        );
    });
    drop(ordering);
    let Some(grace) = grace else {
        return;
    };
    let server = Arc::downgrade(server);
    tokio::spawn(async move { wait_out_grace(server, grace).await });
}

/// The production wait before a failed expiry append is tried again; each later
/// attempt waits twice as long, up to [`DEFAULT_GRACE_EXPIRY_MAX_BACKOFF`].
pub(super) const DEFAULT_GRACE_EXPIRY_BACKOFF: Duration = Duration::from_millis(100);

/// The production cap between two attempts to record an ended grace.
///
/// A store that is down must not busy-loop the timer, and a store that comes
/// back must still heal the lease: the retry never gives up, it only slows
/// down.
pub(super) const DEFAULT_GRACE_EXPIRY_MAX_BACKOFF: Duration = Duration::from_secs(3);

/// Waits out one screen's reconnect grace and gives the screen back when its
/// account did not return.
///
/// One loss starts one timer, and the timer re-reads the deadline: a viewer
/// that reconnects clears it, and a later loss sets a new one.
///
/// A record that refuses the end leaves the control held in both places: the
/// timer tries again under the screen's guard, re-reading the lease so it
/// records one end even when another path settled it meanwhile. It keeps
/// trying with a capped backoff until the lease is settled, so a store that
/// recovers after an outage still records the one end; there is one timer per
/// grace, and it ends when the lease does.
///
/// The timer holds no reference across its wait, so a Space that stops is not
/// kept alive by a grace it will not serve: the wait is in the record and the
/// next process recovers it.
async fn wait_out_grace<S: ScreenHost + 'static>(
    server: std::sync::Weak<S>,
    grace: crate::screens::ControlGrace,
) {
    let mut backoff = server
        .upgrade()
        .map_or(DEFAULT_GRACE_EXPIRY_BACKOFF, |active| {
            active.screens().grace_expiry_backoff()
        });
    'grace: loop {
        let (deadline, clock) = match server.upgrade() {
            Some(server) => (
                server.screens().grace_deadline(grace.computer, grace.bot),
                Arc::clone(server.screens().clock()),
            ),
            None => return,
        };
        let Some(deadline) = deadline else {
            return;
        };
        let now = clock.monotonic_now();
        if deadline > now {
            clock.sleep_until_monotonic(deadline).await;
        }
        loop {
            // Each attempt upgrades the timer's weak reference, so the timer
            // never keeps a stopped Space alive across its wait.
            let Some(active) = server.upgrade() else {
                return;
            };
            let initial_backoff = active.screens().grace_expiry_backoff();
            let max_backoff = active.screens().grace_expiry_max_backoff();
            let Ok(ordering) = active
                .screens()
                .lock_control(grace.computer, grace.bot)
                .await
            else {
                // The Space is closing: the grace stays in the record for the
                // next process to recover.
                return;
            };
            let now = active.screens().clock().monotonic_now();
            let Some(change) =
                active
                    .screens()
                    .expire_intent(grace.computer, grace.bot, grace.controller, now)
            else {
                // Either the grace was extended by a reconnection or the
                // control ended some other way; both leave nothing to do.
                let again = active
                    .screens()
                    .grace_deadline(grace.computer, grace.bot)
                    .is_some();
                drop(ordering);
                if !again {
                    return;
                }
                backoff = initial_backoff;
                continue 'grace;
            };
            // The record takes the end and the resumes it settles before the
            // live grace ends or the Computer hears it: a store failure leaves
            // the control held, and a retry records one end.
            let settled = match crate::screens::control_resume_drafts(
                active.state(),
                change.computer(),
                change.bot(),
            ) {
                Ok(settled) => settled,
                Err(error) => {
                    drop(ordering);
                    eprintln!(
                        "neha: cannot plan an ended screen grace; the screen stays held until the record takes it: {error}"
                    );
                    let clock = Arc::clone(active.screens().clock());
                    drop(active);
                    clock.sleep(backoff).await;
                    backoff = backoff.saturating_mul(2).min(max_backoff);
                    continue;
                }
            };
            match record_control_change(&active, &change, settled).await {
                Ok(resumed) => {
                    let expired =
                        active
                            .screens()
                            .expire(grace.computer, grace.bot, grace.controller, now);
                    debug_assert!(
                        expired.is_some(),
                        "the screen's guard holds the grace it planned on"
                    );
                    notify_control_change(active.links(), active.state(), &change);
                    drop(ordering);
                    for bot in resumed {
                        active.enqueue_bot(bot);
                    }
                    return;
                }
                Err(error) => {
                    drop(ordering);
                    eprintln!(
                        "neha: cannot record an ended screen grace; the screen stays held until the record takes it: {error}"
                    );
                    let clock = Arc::clone(active.screens().clock());
                    drop(active);
                    clock.sleep(backoff).await;
                    backoff = backoff.saturating_mul(2).min(max_backoff);
                    // The retry re-reads the lease under the guard: a release or
                    // a reconnection in between ends its work here.
                }
            }
        }
    }
}

/// Tells one Computer who holds a screen after a control change.
///
/// The Computer that serves the screen now hears it, not the channel the
/// viewer attached to: a reconnect replaces a channel, and the new one must
/// learn the change too.
pub(crate) fn notify_control_change(
    links: &crate::computer_link::ComputerLinks,
    state: neha_record::state::StateRef<'_>,
    change: &crate::screens::ControlChange,
) {
    let Some(link) = links.link(change.computer()) else {
        return;
    };
    // The record took the change before this notice, so the generation it
    // carries is the one the action's dispatch is judged against.
    let generation = screen_generation(state, change.computer(), change.bot());
    // A claim holds the screen; a release or an expired grace frees it.
    notify_control_mode(
        &link,
        change.session(),
        change.bot(),
        change.controlled(),
        change.controlled(),
        generation,
    );
}

/// Tells one Computer that a connected session holds its screen.
pub(crate) fn notify_control_held(
    links: &crate::computer_link::ComputerLinks,
    state: neha_record::state::StateRef<'_>,
    computer: Id,
    session: &str,
    bot: Id,
) {
    let Some(link) = links.link(computer) else {
        return;
    };
    let generation = screen_generation(state, computer, bot);
    notify_control_mode(&link, session, bot, true, true, generation);
}

/// Returns one screen's handoff generation as the record holds it.
pub(crate) fn screen_generation(
    state: neha_record::state::StateRef<'_>,
    computer: Id,
    bot: Id,
) -> u64 {
    state
        .read()
        .map(|state| state.screen_generation(computer, bot))
        .unwrap_or(0)
}

/// Tells one Computer that a Bot's move or deletion ended the control of the
/// screen it left.
///
/// When `BotDeleted` committed in the same batch as the release, the Bot's
/// Hosted `screen_generations` entry is already cleaned up; `floor_generation`
/// supplies the pre-delete release generation (`claim + 1`) so the Computer
/// still observes a strictly monotonic release frame.
pub(crate) fn notify_control_moved(
    links: &crate::computer_link::ComputerLinks,
    state: neha_record::state::StateRef<'_>,
    control: &crate::screens::EndedControl,
    bot: Id,
    floor_generation: Option<u64>,
) {
    let Some(link) = links.link(control.computer) else {
        return;
    };
    let generation =
        screen_generation(state, control.computer, bot).max(floor_generation.unwrap_or(0));
    notify_control_mode(&link, &control.session, bot, false, false, generation);
}

/// Tells one Computer that a screen is held for its User inside the reconnect
/// grace.
///
/// No session is connected, so nothing routes input, but the screen still
/// belongs to the User: its desktop must stay up and the Bot's screen actions
/// stay paused until the release or the end of the grace.
pub(crate) fn notify_control_grace(
    links: &crate::computer_link::ComputerLinks,
    state: neha_record::state::StateRef<'_>,
    computer: Id,
    session: &str,
    bot: Id,
) {
    let Some(link) = links.link(computer) else {
        return;
    };
    let generation = screen_generation(state, computer, bot);
    notify_control_mode(&link, session, bot, false, true, generation);
}

/// Tells one Hosted Computer the new generation of every screen after its
/// desktop resolution changed.
///
/// A resolution change moves every Bot's screen generation, so input a Bot
/// chose from an older picture is refused by the Space and by the Computer.
/// The Computer already applied the size through the acknowledged request, so
/// each screen's control notice names the new generation. A free screen is
/// stated as not controlled and not held, which clears nothing but its
/// generation; a held screen keeps the session and hold state the Space holds.
/// Each screen notice is sent under the screen's ordering guard, so a claim or
/// release that races it lands wholly before or after.
pub(crate) async fn notify_screen_generation(
    screens: &crate::screens::Screens,
    links: &crate::computer_link::ComputerLinks,
    state: neha_record::state::StateRef<'_>,
    computer: Id,
) {
    let Some(link) = links.link(computer) else {
        return;
    };
    let bots: Vec<Id> = state
        .read()
        .map(|state| {
            state
                .bots()
                .filter(|bot| bot.computer == computer)
                .map(|bot| bot.id)
                .collect()
        })
        .unwrap_or_default();
    for bot in bots {
        let Ok(ordering) = screens.lock_control(computer, bot).await else {
            return;
        };
        let generation = screen_generation(state, computer, bot);
        let sent = match screens.held_screen(computer, bot) {
            Some(held) => link.notify_control(HostFrame::ControlMode {
                session: held.session,
                bot: bot.to_string(),
                controlled: held.controlled,
                held: true,
                generation,
            }),
            // A free screen has no session to name; its notice states only the
            // generation the Computer refuses stale input against.
            None => link.notify_control(HostFrame::ControlMode {
                session: String::new(),
                bot: bot.to_string(),
                controlled: false,
                held: false,
                generation,
            }),
        };
        drop(ordering);
        if !sent {
            return;
        }
    }
}

/// Tells one Computer that a session holds, or no longer holds, its screen.
///
/// The notice is reliable: a queue that cannot take it closes the channel, and
/// the reconnect restates the Space's state. An acknowledgement to a viewer
/// must never outlive the truth the Computer was told.
fn notify_control_mode(
    link: &crate::computer_link::ComputerLink,
    session: &str,
    bot: Id,
    controlled: bool,
    held: bool,
    generation: u64,
) {
    let _ = link.notify_control(HostFrame::ControlMode {
        session: session.to_owned(),
        bot: bot.to_string(),
        controlled,
        held,
        generation,
    });
}

/// What ending a lost input session found.
pub(crate) enum LostInputEnd {
    /// The control ended and any resumed Bot was enqueued after the guard.
    Ended,
    /// The session no longer controlled the screen, so nothing was recorded.
    AlreadyFree,
    /// The record refused the end: control is unchanged and unacknowledged.
    Unrecorded,
}

/// Ends the control of a session whose key or button the bounded queue could
/// not take.
///
/// A dropped key-up would leave the desktop holding a key the User released,
/// and a dropped press would make one they hold invisible to the desktop. The
/// Space gives the screen back instead: the record takes the end, the Computer
/// hears it and releases what that session still holds down, the runs the
/// screen paused resume, and the viewer is told its keyboard and mouse no
/// longer reach the desktop. A store failure records nothing and tells
/// nothing: a control the record does not hold is not acknowledged.
pub(crate) async fn end_lost_input<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    session: &str,
    computer: Id,
    bot: Id,
) -> LostInputEnd {
    let Ok(ordering) = server.screens().lock_control(computer, bot).await else {
        // The Space is closing: the end is neither recorded nor acknowledged.
        return LostInputEnd::Unrecorded;
    };
    let Some(change) = server.screens().release_intent(session) else {
        drop(ordering);
        return LostInputEnd::AlreadyFree;
    };
    // The record takes the end and the resumes it settles before the live
    // control ends or the Computer hears it.
    let settled = match crate::screens::control_resume_drafts(
        server.state(),
        change.computer(),
        change.bot(),
    ) {
        Ok(settled) => settled,
        Err(error) => {
            eprintln!("neha: cannot plan a lost input session: {error}");
            drop(ordering);
            return LostInputEnd::Unrecorded;
        }
    };
    let resumed = match record_control_change(server, &change, settled).await {
        Ok(resumed) => resumed,
        Err(error) => {
            eprintln!("neha: cannot record a lost input session: {error}");
            drop(ordering);
            return LostInputEnd::Unrecorded;
        }
    };
    let released = server.screens().release(session);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the loss planned on"
    );
    notify_control_change(server.links(), server.state(), &change);
    drop(ordering);
    for bot in resumed {
        server.enqueue_bot(bot);
    }

    LostInputEnd::Ended
}

/// The record event one screen control change writes.
///
/// One shape for every path that ends a control: a viewer's release, the end
/// of the grace, a command that releases the screen by name, and a Bot that
/// moves.
pub(crate) fn control_change_draft(change: &crate::screens::ControlChange) -> EventDraft {
    control_draft(
        change.session(),
        change.computer(),
        change.bot(),
        change.controller(),
        change.action(),
    )
}

/// The record event a Bot's move writes for the control its old screen lost.
pub(crate) fn control_moved_draft(control: &crate::screens::EndedControl, bot: Id) -> EventDraft {
    control_draft(
        &control.session,
        control.computer,
        bot,
        control.controller,
        "moved",
    )
}

/// The record event a Bot's deletion writes for the control its screen lost.
pub(crate) fn control_released_draft(
    control: &crate::screens::EndedControl,
    bot: Id,
) -> EventDraft {
    control_draft(
        &control.session,
        control.computer,
        bot,
        control.controller,
        "released",
    )
}

/// The record event one control change writes, under its action's name.
fn control_draft(session: &str, computer: Id, bot: Id, controller: Id, action: &str) -> EventDraft {
    EventDraft::new(
        EventKind::ScreenControl,
        Author::User(controller),
        serde_json::json!({
            "session": session,
            "computer": computer,
            "bot": bot,
            "controller": controller,
            "action": action,
        }),
    )
}

/// Records one screen control change and the waits it settles, for readers of
/// the record.
///
/// The change and the resumes or conversions it causes commit together: a
/// restart either reads both or neither. The caller persists before it applies
/// the live change or tells the Computer, so a store failure leaves the lease
/// and the runs' waits as they were and a retry records exactly one
/// transition. Returns whether the append resumed any run, so the caller wakes
/// its Bot's queue.
pub(crate) async fn record_control_change<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    change: &crate::screens::ControlChange,
    settled: Vec<EventDraft>,
) -> Result<Vec<Id>, StoreError> {
    let resumed = resumed_bots(&settled);
    let mut drafts = vec![control_change_draft(change)];
    drafts.extend(settled);
    record_events(
        server,
        format!("screen.control:{}:{}", change.session(), change.action()),
        drafts,
    )
    .await?;

    Ok(resumed)
}

/// Appends and applies events that are not a command's answer, and streams
/// them.
pub(crate) async fn record_events<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    key: String,
    drafts: Vec<EventDraft>,
) -> Result<(), StoreError> {
    if drafts.is_empty() {
        return Ok(());
    }
    server
        .store()
        .append(AppendRequest::new(Id::new(), key, drafts))
        .await?;

    Ok(())
}

pub(crate) fn session_can_control<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    session: &str,
    computer: Id,
) -> bool {
    server
        .screens()
        .inner
        .lock()
        .expect("control state")
        .sessions
        .get(session)
        .is_some_and(|entry| !entry.shared || server.links().supports_local_control(computer))
}

/// What one viewer's claim settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClaimOutcome {
    /// The claim took the screen and the record holds the change.
    Claimed,
    /// The session already held the screen, or took back its account's grace.
    AlreadyHeld,
    /// The session took over the live lease another session of its account
    /// held on the same screen; no new control change was recorded.
    TakenOver,
    /// The session could not claim the screen.
    Refused(ControlRefusal),
    ReadOnly,
    /// The record refused the claim, so the live lease did not move.
    Unrecorded,
}

/// Claims one screen for a viewer and settles the record before the live lease.
///
/// The screen's guard stays held from the claim's plan through the Computer
/// notice. The caller maps the outcome to the viewer's frame and pointer state.
async fn claim_control_with<S: ScreenHost + ?Sized, F, Fut>(
    server: &Arc<S>,
    session: &str,
    account: Id,
    pause: Option<F>,
) -> ClaimOutcome
where
    F: FnOnce(Id) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let Some((held_computer, held_bot)) = server.screens().control_target(session) else {
        return ClaimOutcome::Refused(ControlRefusal::Taken);
    };
    // Every change of one screen's control and the Computer notice it sends
    // happen under the same guard, so a reconnect's restatement can never be
    // overwritten by a change it raced. A claim on a shared Computer also
    // holds the guards of the screens whose control it may move from, in a
    // fixed order, so two opposite moves cannot deadlock over them.
    let guards = loop {
        let pairs = server.screens().claim_lock_pairs(session);
        if pairs.is_empty() {
            return ClaimOutcome::Refused(ControlRefusal::Taken);
        }
        let Ok(guards) = server.screens().lock_screen_pairs(&pairs).await else {
            // The Space is closing: a poisoned projection records no claim and
            // moves no live lease.
            return ClaimOutcome::Unrecorded;
        };
        if server.screens().claim_lock_pairs(session) == pairs {
            break guards;
        }
        drop(guards);
    };
    // The claim is planned, recorded, and only then applied: the record takes
    // the change and the waits it settles before the Space holds the screen or
    // the Computer hears it. A store failure then leaves a retry exactly one
    // transition to make.
    if !session_can_control(server, session, held_computer) {
        return ClaimOutcome::ReadOnly;
    }
    let intent = match server.screens().claim_intent(session) {
        Ok(intent) => intent,
        Err(refusal) => {
            drop(guards);
            return ClaimOutcome::Refused(refusal);
        }
    };
    // The claim's plan is ordered with everything that converts or answers an
    // accepted takeover on this screen: a test can hold it here to race one.
    if let Some(pause) = pause {
        pause(held_computer).await;
    }
    let mut resumed = Vec::new();
    let mut deferred_releases = Vec::new();
    let intent = match intent {
        crate::screens::ControlClaim::Migrated { releases, target } => {
            // A shared Computer has one keyboard and mouse: the account's
            // control of the Bot it moves from ends in the record and in the
            // live screens before the new screen's claim is recorded. The old
            // viewer learns it lost control now, and the old Bot's waiting
            // Runs resume. The Computer's release notice waits until the new
            // screen's claim is stated: a release first would let the
            // daemon's machine lease drop, and another Space could take the
            // physical machine in the gap before the new claim arrives.
            for release in &releases {
                let settled = match control_resume_drafts(
                    server.state(),
                    release.computer(),
                    release.bot(),
                ) {
                    Ok(settled) => settled,
                    Err(error) => {
                        eprintln!("neha: cannot plan a screen migration: {error}");
                        notify_deferred_releases(server, &deferred_releases);
                        drop(guards);
                        enqueue_resumed(server, resumed);
                        return ClaimOutcome::Unrecorded;
                    }
                };
                match record_control_change(server, release, settled).await {
                    Ok(bots) => resumed.extend(bots),
                    Err(error) => {
                        eprintln!("neha: cannot record a screen migration: {error}");
                        notify_deferred_releases(server, &deferred_releases);
                        drop(guards);
                        enqueue_resumed(server, resumed);
                        return ClaimOutcome::Unrecorded;
                    }
                }
                let applied = server.screens().release_held(
                    release.computer(),
                    release.bot(),
                    release.controller(),
                );
                debug_assert!(
                    applied.is_some(),
                    "the screen's guard holds the control the migration moves from"
                );
                deferred_releases.push(release.clone());
            }
            *target
        }
        intent => intent,
    };
    // The claim takes the screen a User accepted a takeover request for: their
    // wait becomes a wait for control, in the same append as the control change
    // that made it true.
    let settled = claim_takeover_drafts(server.state(), held_computer, held_bot, account);
    match intent {
        crate::screens::ControlClaim::Claimed(change) => {
            match record_control_change(server, &change, settled).await {
                Ok(bots) => resumed.extend(bots),
                Err(error) => {
                    eprintln!("neha: cannot record a screen claim: {error}");
                    // The old screen's release is recorded and live already:
                    // tell the Computer before giving up, or its lease would
                    // outlive the Space's record of it.
                    notify_deferred_releases(server, &deferred_releases);
                    drop(guards);
                    enqueue_resumed(server, resumed);
                    return ClaimOutcome::Unrecorded;
                }
            }
            // The record holds the change: the live lease moves now, and only
            // now does the Computer hear the hold.
            let claimed = server.screens().claim(session);
            debug_assert!(
                claimed.is_ok(),
                "the screen's guard holds the claim it planned on"
            );
            notify_control_change(server.links(), server.state(), &change);
            // The new screen holds the shared Computer before the old Bot's
            // release reaches it, so its lease never has a gap another Space
            // could claim the machine in.
            notify_deferred_releases(server, &deferred_releases);
            mark_screen_interactive(server, held_computer);
            drop(guards);
            enqueue_resumed(server, resumed);
            ClaimOutcome::Claimed
        }
        crate::screens::ControlClaim::AlreadyHeld => {
            // A second claim still confirms who controls, and it binds a
            // takeover request this account accepted while the screen was
            // already held: the acceptance becomes the wait for control the
            // release then answers.
            if !settled.is_empty()
                && let Err(error) =
                    record_events(server, format!("screen.control:claim:{session}"), settled).await
            {
                eprintln!("neha: cannot record a screen claim: {error}");
                notify_deferred_releases(server, &deferred_releases);
                drop(guards);
                enqueue_resumed(server, resumed);
                return ClaimOutcome::Unrecorded;
            }
            // The claim takes back a control that waited inside its grace only
            // after the record took what it binds.
            let held = server.screens().claim(session);
            debug_assert!(
                held.is_ok(),
                "the screen's guard holds the claim it planned on"
            );
            if server.screens().controls(session) {
                notify_control_held(
                    server.links(),
                    server.state(),
                    held_computer,
                    session,
                    held_bot,
                );
            }
            notify_deferred_releases(server, &deferred_releases);
            mark_screen_interactive(server, held_computer);
            drop(guards);
            enqueue_resumed(server, resumed);
            ClaimOutcome::AlreadyHeld
        }
        crate::screens::ControlClaim::TakenOver { previous } => {
            // The same account's new session takes the live lease over: the
            // record keeps the one claim and the generation stays as it is.
            if !settled.is_empty()
                && let Err(error) =
                    record_events(server, format!("screen.control:claim:{session}"), settled).await
            {
                eprintln!("neha: cannot record a screen claim: {error}");
                notify_deferred_releases(server, &deferred_releases);
                drop(guards);
                enqueue_resumed(server, resumed);
                return ClaimOutcome::Unrecorded;
            }
            let held = server.screens().claim(session);
            debug_assert!(
                matches!(held, Ok(crate::screens::ControlClaim::TakenOver { .. })),
                "the screen's guard holds the claim it planned on"
            );
            // The Computer replaces the session that holds the same lease and
            // lets go of what the old session held down; the old viewer learns
            // that its keyboard and mouse no longer reach the desktop.
            notify_control_held(
                server.links(),
                server.state(),
                held_computer,
                session,
                held_bot,
            );
            server
                .screens()
                .report(&previous, held_computer, ScreenEvent::ControlReleased);
            notify_deferred_releases(server, &deferred_releases);
            mark_screen_interactive(server, held_computer);
            drop(guards);
            enqueue_resumed(server, resumed);
            ClaimOutcome::TakenOver
        }
        crate::screens::ControlClaim::Migrated { .. } => {
            unreachable!("the migration is split from the claim it moves to")
        }
    }
}

/// Tells the Computer about the releases a shared-Computer migration held
/// back until the new screen's claim was stated.
fn notify_deferred_releases<S: ScreenHost + ?Sized>(server: &Arc<S>, releases: &[ControlChange]) {
    for release in releases {
        notify_control_change(server.links(), server.state(), release);
    }
}

/// Wakes the Bots whose waiting Runs a recorded change resumed.
fn enqueue_resumed<S: ScreenHost + ?Sized>(server: &Arc<S>, bots: Vec<Id>) {
    for bot in bots {
        server.enqueue_bot(bot);
    }
}

/// Marks the Desktop interactive because a viewer now holds its screen.
///
/// Screen control is work a person drives, so the Worker keeps the interactive
/// idle window after it instead of the short one a silent check gets.
fn mark_screen_interactive<S: ScreenHost + ?Sized>(server: &Arc<S>, computer: Id) {
    if let Some(workers) = server.worker_runtime() {
        workers.mark_interactive(computer);
    }
}

/// Claims one screen for a viewer and settles the record before the live lease.
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) async fn claim_control<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    session: &str,
    account: Id,
) -> ClaimOutcome {
    claim_control_with(
        server,
        session,
        account,
        None::<fn(Id) -> std::future::Ready<()>>,
    )
    .await
}

/// The claim operation with the test-only pause inside its ordering guard.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn claim_control_with_pause<S: ScreenHost + ?Sized, F, Fut>(
    server: &Arc<S>,
    session: &str,
    account: Id,
    pause: F,
) -> ClaimOutcome
where
    F: FnOnce(Id) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    claim_control_with(server, session, account, Some(pause)).await
}

/// A permissions change is ordered with claims and input. Losing required
/// access gives back a live or in-grace Local lease and resumes its Bots.
pub(crate) async fn update_permissions<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    link: &Arc<crate::computer_link::ComputerLink>,
    permissions: Vec<neha_computer::channel::PlatformPermission>,
    desktop_power: Option<neha::computer::DesktopPowerState>,
) -> Result<(), StoreError> {
    let computer = link.computer;
    let _guard = server
        .screens()
        .scope_guard((computer, None))
        .lock_owned()
        .await;
    if !server
        .links()
        .link(computer)
        .is_some_and(|live| Arc::ptr_eq(&live, link))
    {
        return Ok(());
    }
    server
        .links()
        .update_permissions(link, permissions, desktop_power);
    if link.supports_local_control() {
        return Ok(());
    }
    let change = {
        let inner = server.screens().inner.lock().expect("control state");
        inner
            .controls
            .iter()
            .find_map(|(&(machine, bot), control)| {
                (machine == computer && control.shared)
                    .then(|| inner.pending_release(computer, bot, control.account))
                    .flatten()
            })
    };
    if let Some(change) = change {
        let drafts = control_resume_drafts(server.state(), computer, change.bot())?;
        let bots = record_control_change(server, &change, drafts).await?;
        server
            .screens()
            .release_held(computer, change.bot(), change.controller());
        notify_control_change(server.links(), server.state(), &change);
        drop(_guard);
        for bot in bots {
            server.enqueue_bot(bot);
        }
    }
    Ok(())
}

/// What one viewer's release settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseOutcome {
    /// The release settled and any resumed Bot was enqueued after the guard.
    Released,
    /// The session did not hold the screen.
    AlreadyFree,
    /// The record refused the release, so the live lease did not move.
    Unrecorded,
}

/// Releases one viewer's screen and settles the record before the live lease.
///
/// The screen's guard stays held through the Computer notice. A resumed Bot is
/// enqueued only after that guard is released.
pub(crate) async fn release_control<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    session: &str,
) -> ReleaseOutcome {
    let Some((held_computer, held_bot)) = server.screens().control_target(session) else {
        return ReleaseOutcome::AlreadyFree;
    };
    let Ok(ordering) = server.screens().lock_control(held_computer, held_bot).await else {
        // The Space is closing: nothing is recorded and the control stays as
        // the record has it.
        return ReleaseOutcome::Unrecorded;
    };
    let Some(change) = server.screens().release_intent(session) else {
        drop(ordering);
        return ReleaseOutcome::AlreadyFree;
    };
    // The record takes the release and the resumes it settles before the live
    // lease gives the screen back or the Computer hears it. A store failure
    // leaves the screen held, so the retry records one release and wakes the
    // waiting run.
    let settled = match control_resume_drafts(server.state(), change.computer(), change.bot()) {
        Ok(settled) => settled,
        Err(error) => {
            eprintln!("neha: cannot plan a screen release: {error}");
            drop(ordering);
            return ReleaseOutcome::Unrecorded;
        }
    };
    match record_control_change(server, &change, settled).await {
        Ok(resumed) => {
            let released = server.screens().release(session);
            debug_assert!(
                released.is_some(),
                "the screen's guard holds the control it planned on"
            );
            notify_control_change(server.links(), server.state(), &change);
            drop(ordering);
            for bot in resumed {
                server.enqueue_bot(bot);
            }
            ReleaseOutcome::Released
        }
        Err(error) => {
            eprintln!("neha: cannot record a screen release: {error}");
            drop(ordering);
            ReleaseOutcome::Unrecorded
        }
    }
}

/// What one viewer's reconnect inheritance settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InheritOutcome {
    /// The reconnected session routes the screen's input again.
    Inherited,
    /// No waiting control belonged to the reconnected account.
    NotInherited,
}

/// Takes back one account's waiting control for a reconnected viewer.
///
/// The screen's guard stays held from the deadline check through the Computer
/// notice, so a release that raced the reconnection is ordered before or after
/// the whole step.
async fn inherit_control_with<S: ScreenHost + ?Sized, F, Fut>(
    server: &Arc<S>,
    session: &str,
    pause: Option<F>,
) -> InheritOutcome
where
    F: FnOnce(Id) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let Some((held_computer, held_bot)) = server.screens().control_target(session) else {
        return InheritOutcome::NotInherited;
    };
    let Ok(ordering) = server.screens().lock_control(held_computer, held_bot).await else {
        // The Space is closing: the viewer keeps no inherited control.
        return InheritOutcome::NotInherited;
    };
    if !session_can_control(server, session, held_computer) {
        return InheritOutcome::NotInherited;
    }
    let inherited = server.screens().inherit(session);
    // The inheritance, the notice the Computer hears, and the answer the viewer
    // reads are one step under the guard.
    if let Some(pause) = pause {
        pause(held_computer).await;
    }
    if inherited {
        notify_control_held(
            server.links(),
            server.state(),
            held_computer,
            session,
            held_bot,
        );
    }
    drop(ordering);
    if inherited {
        InheritOutcome::Inherited
    } else {
        InheritOutcome::NotInherited
    }
}

/// Takes back one account's waiting control for a reconnected viewer.
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) async fn inherit_control<S: ScreenHost + ?Sized>(
    server: &Arc<S>,
    session: &str,
) -> InheritOutcome {
    inherit_control_with(server, session, None::<fn(Id) -> std::future::Ready<()>>).await
}

/// The inheritance operation with the test-only pause inside its ordering guard.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn inherit_control_with_pause<S: ScreenHost + ?Sized, F, Fut>(
    server: &Arc<S>,
    session: &str,
    pause: F,
) -> InheritOutcome
where
    F: FnOnce(Id) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    inherit_control_with(server, session, Some(pause)).await
}

#[cfg(any(test, feature = "test-support"))]
static RESUME_FREE_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause before one Bot's free screen resumes its runs.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_resume_free_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    RESUME_FREE_PAUSES.arm(bot)
}

/// Waits before a free screen resumes its runs, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_resume_free(bot: Id) {
    RESUME_FREE_PAUSES.hit(&bot).await;
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::seq::Seq;
    use serde_json::json;

    use super::{
        CONTROL_GRACE, ControlChange, ControlClaim, ControlRefusal, ControlResume, HeldScreen,
        Screens, resume_if_free,
    };
    use crate::home::Home;
    use crate::screens::{ScreenEvent, Viewer};
    use crate::server::SpaceServer;
    use neha_record_sql::store::AppendRequest;

    fn screens() -> Screens {
        Screens::default()
    }

    fn viewer(screens: &Screens, computer: Id, bot: Id, account: Id) -> Viewer {
        screens.open(computer, bot, account)
    }

    #[tokio::test]
    async fn a_free_screen_resume_retries_a_transient_store_failure() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let server = SpaceServer::open(Home::open(directory.path()).unwrap())
            .await
            .expect("the Space");
        server.screens.use_fast_timings_for_test();
        let owner = server
            .identity
            .create_delegated_account("neha-host", "test:owner", "Owner", neha::role::Role::Owner)
            .await
            .expect("the Owner account");
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let command = Id::new();
        let user = Author::User(owner.id);
        let run_data = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": command,
            "message": Id::new(),
        });
        server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "free-screen-resume-seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        user,
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        user,
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "managed",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        user,
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        user,
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                        .acting(owner.id),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data)
                        .acting(owner.id),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({"run": run, "reason": "control"}),
                    )
                    .acting(owner.id),
                ],
            ))
            .await
            .expect("the waiting Run is seeded");

        // Every retry but the last fails, so the resume must use all attempts
        // and the capped backoff before recording the wait's one resume.
        for _ in 0..super::RESUME_FREE_ATTEMPTS - 1 {
            server
                .record
                .refuse_next_append_matching_for_test("run.resume:");
        }
        let resumed = resume_if_free(
            ControlResume {
                state: &server.state,
                screens: &server.screens,
                store: &server.store,
            },
            run,
        )
        .await;
        assert_eq!(resumed, Some(vec![bot]));
        let events = server
            .store
            .reader()
            .events_from(Seq::ZERO, 1_000)
            .await
            .expect("the recorded events");
        assert_eq!(
            events
                .events
                .iter()
                .filter(|event| event.kind == EventKind::RunResumed
                    && event.data["run"] == json!(run.to_string()))
                .count(),
            1,
            "one wait records one resume despite the transient failure"
        );
    }

    #[test]
    fn a_free_screen_resume_backoff_reaches_the_cap_within_the_switch_window() {
        let waits: Vec<Duration> = super::resume_free_waits().collect();
        assert_eq!(
            waits,
            vec![
                Duration::from_millis(250),
                Duration::from_millis(500),
                Duration::from_secs(1),
                Duration::from_secs(2),
            ]
        );
        assert_eq!(waits.last().copied(), Some(super::RESUME_FREE_MAX_BACKOFF));
        let total: Duration = waits.iter().copied().sum();
        assert!(
            total >= Duration::from_secs(3) && total <= Duration::from_secs(5),
            "the retry waits cover a transient database switch: {total:?}"
        );
        assert_eq!(super::RESUME_FREE_ATTEMPTS, waits.len() + 1);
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
    fn a_same_account_second_viewer_takes_over_and_another_account_is_refused() {
        let screens = screens();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);
        screens.claim(&first.session).expect("the screen is free");

        let second = viewer(&screens, computer, bot, account);
        assert_eq!(
            screens.claim(&second.session),
            Ok(ControlClaim::TakenOver {
                previous: first.session.clone(),
            }),
            "the same account's second viewer takes the live lease over"
        );
        assert!(screens.controls(&second.session));
        assert!(!screens.controls(&first.session));
        assert_eq!(
            screens.release_intent(&first.session),
            None,
            "the replaced session cannot unlock the control that took over"
        );
        assert!(screens.controls(&second.session));
        assert_eq!(
            screens.held_screen(computer, bot),
            Some(HeldScreen {
                session: second.session.clone(),
                bot,
                controlled: true,
            })
        );

        let other = viewer(&screens, computer, bot, Id::new());
        assert_eq!(
            screens.claim(&other.session),
            Err(ControlRefusal::Taken),
            "another account's viewer is still refused"
        );
        assert!(!screens.controls(&other.session));
        assert_eq!(
            ControlRefusal::Taken.to_string(),
            "another viewer is using this screen"
        );
    }

    #[test]
    fn a_shared_computer_moves_control_between_the_same_accounts_bots() {
        let screens = screens();
        let computer = Id::new();
        let account = Id::new();
        let (alpha, beta) = (Id::new(), Id::new());
        let first = screens.open_scoped(computer, alpha, account, true);
        let second = screens.open_scoped(computer, beta, account, true);
        assert!(matches!(
            screens.claim(&first.session),
            Ok(ControlClaim::Claimed(_))
        ));

        // The plan names the Bot whose control ends and the Bot the claim
        // moves to, without changing either until it applies.
        let plan = screens
            .claim_intent(&second.session)
            .expect("the account holds the shared Computer");
        assert_eq!(
            plan,
            ControlClaim::Migrated {
                releases: vec![ControlChange::Released {
                    session: first.session.clone(),
                    computer,
                    bot: alpha,
                    controller: account,
                }],
                target: Box::new(ControlClaim::Claimed(ControlChange::Claimed {
                    session: second.session.clone(),
                    computer,
                    bot: beta,
                    controller: account,
                })),
            }
        );
        assert!(screens.controls(&first.session));
        assert_eq!(screens.claim(&second.session), Ok(plan));
        assert!(screens.controls(&second.session));
        assert!(!screens.controls(&first.session));
        assert_eq!(screens.held(), vec![(computer, beta)]);

        // Another account cannot claim another Bot while this account holds
        // the Computer, nor take the screen this account holds.
        let other_account = Id::new();
        let other_bot = screens.open_scoped(computer, Id::new(), other_account, true);
        assert_eq!(
            screens.claim(&other_bot.session),
            Err(ControlRefusal::Taken),
            "another account cannot take a controlled shared Computer"
        );
        let same_screen = screens.open_scoped(computer, beta, other_account, true);
        assert_eq!(
            screens.claim(&same_screen.session),
            Err(ControlRefusal::Taken)
        );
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
            viewer.control_events.try_recv(),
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

    #[tokio::test]
    async fn a_poisoned_state_refuses_the_control_guards_and_stops_teardown() {
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let poisoner = state.clone();
        std::thread::spawn(move || {
            let _guard = poisoner.write().expect("an unpoisoned state");
            panic!("poison the Hot state");
        })
        .join()
        .expect_err("the writer panicked while holding the lock");
        let screens = Screens::with_state(state);
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let first = viewer(&screens, computer, bot, account);

        assert!(
            screens.lock_control(computer, bot).await.is_err(),
            "a poisoned projection refuses the screen's guard"
        );
        assert!(
            screens.lock_controls_for_bot(bot).await.is_err(),
            "a poisoned projection refuses every guard of the Bot's screens"
        );
        assert!(
            screens
                .inner
                .lock()
                .expect("control state")
                .guards
                .is_empty(),
            "a poisoned projection must not fabricate a screen key or hand out a guard"
        );

        // A teardown that would take the guards first stops without ending the
        // sessions it cannot order.
        let ended = screens.close_for_bot(bot).await;
        assert!(ended.sessions.is_empty());
        assert!(ended.control.is_none());
        let registered = screens.inner.lock().expect("control state").sessions.len();
        assert_eq!(registered, 1, "the session outlives the poisoned teardown");
        assert!(
            screens.control_target(&first.session).is_some(),
            "the viewer is still registered for a later teardown"
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod operation_tests {
    use std::sync::Arc;

    use neha::id::Id;

    use super::{
        ClaimOutcome, ControlRefusal, InheritOutcome, ReleaseOutcome, claim_control_with_pause,
        inherit_control_with_pause, release_control,
    };
    use crate::home::Home;
    use crate::screens::ScreenEvent;
    use crate::server::test_support::server_for_test;
    use crate::space::start::start_with_clock;
    use neha_record::clock::ManualClock;

    #[tokio::test]
    async fn viewer_control_operations_settle_the_lease_and_return_domain_outcomes() {
        let directory = tempfile::tempdir().expect("temporary home");
        let home =
            Home::open_with_ticket_directory(directory.path(), directory.path().join("tickets"))
                .expect("home");
        let running = start_with_clock(home, 0, Arc::new(ManualClock::default()))
            .await
            .expect("Space");
        let server = server_for_test(&running);
        let computer = Id::new();
        let bot = Id::new();
        let account = Id::new();
        let first = server.screens.open(computer, bot, account);

        let before = server.store.last_seq().await.expect("record cursor");
        assert_eq!(
            claim_control_with_pause(server, &first.session, account, |_| async {}).await,
            ClaimOutcome::Claimed
        );
        assert!(server.screens.controls(&first.session));
        assert_ne!(
            server.store.last_seq().await.expect("record cursor"),
            before,
            "the claim is recorded before the live lease moves"
        );
        assert_eq!(
            claim_control_with_pause(server, &first.session, account, |_| async {}).await,
            ClaimOutcome::AlreadyHeld
        );
        let other_account = Id::new();
        let other = server.screens.open(computer, bot, other_account);
        assert_eq!(
            claim_control_with_pause(server, &other.session, other_account, |_| async {}).await,
            ClaimOutcome::Refused(ControlRefusal::Taken)
        );
        assert_eq!(
            release_control(server, &first.session).await,
            ReleaseOutcome::Released
        );
        assert!(!server.screens.controls(&first.session));
        assert_eq!(
            release_control(server, &first.session).await,
            ReleaseOutcome::AlreadyFree
        );
        assert_eq!(
            inherit_control_with_pause(server, &first.session, |_| async {}).await,
            InheritOutcome::NotInherited
        );

        assert_eq!(
            claim_control_with_pause(server, &first.session, account, |_| async {}).await,
            ClaimOutcome::Claimed
        );
        server
            .screens
            .close(&first.session)
            .expect("the controlling session starts its grace");
        let second = server.screens.open(computer, bot, account);
        assert!(second.inherited_control);
        assert_eq!(
            inherit_control_with_pause(server, &second.session, |_| async {}).await,
            InheritOutcome::Inherited
        );
        assert!(server.screens.controls(&second.session));
        assert_eq!(
            release_control(server, &second.session).await,
            ReleaseOutcome::Released
        );

        running.shutdown().await;
    }

    #[tokio::test]
    async fn a_same_account_second_session_takes_over_without_a_new_control_event() {
        let directory = tempfile::tempdir().expect("temporary home");
        let home =
            Home::open_with_ticket_directory(directory.path(), directory.path().join("tickets"))
                .expect("home");
        let running = start_with_clock(home, 0, Arc::new(ManualClock::default()))
            .await
            .expect("Space");
        let server = server_for_test(&running);
        let computer = Id::new();
        let bot = Id::new();
        let account = Id::new();
        let mut first = server.screens.open(computer, bot, account);
        let relay = server
            .screens
            .attach(&first.session, computer)
            .expect("the test Computer attaches to its own session");
        for index in 0..crate::screens::SCREEN_QUEUE {
            relay
                .bytes_tx
                .try_send(vec![index as u8])
                .expect("the picture queue takes its bound");
        }
        assert_eq!(
            server.screens.picture_backlog_for_test(&first.session),
            crate::screens::SCREEN_QUEUE,
            "the picture queue is full before the takeover"
        );
        assert_eq!(
            claim_control_with_pause(server, &first.session, account, |_| async {}).await,
            ClaimOutcome::Claimed
        );
        let before = server.store.last_seq().await.expect("record cursor");

        let second = server.screens.open(computer, bot, account);
        assert_eq!(
            claim_control_with_pause(server, &second.session, account, |_| async {}).await,
            ClaimOutcome::TakenOver
        );
        assert!(server.screens.controls(&second.session));
        assert!(!server.screens.controls(&first.session));
        assert_eq!(
            first.control_events.try_recv(),
            Ok(ScreenEvent::ControlReleased),
            "a full picture queue never drops the takeover notice: the replaced viewer is told its keyboard and mouse no longer reach the desktop"
        );
        assert_eq!(
            first.to_viewer.try_recv(),
            Ok(vec![0]),
            "the queued picture chunks stay on their own channel"
        );
        drop(relay);
        assert_eq!(
            server.store.last_seq().await.expect("record cursor"),
            before,
            "a takeover records no new control event"
        );
        assert_eq!(
            release_control(server, &first.session).await,
            ReleaseOutcome::AlreadyFree,
            "the replaced session cannot unlock the control that took over"
        );
        assert!(server.screens.controls(&second.session));

        let other = server.screens.open(computer, bot, Id::new());
        assert_eq!(
            claim_control_with_pause(server, &other.session, other.account, |_| async {}).await,
            ClaimOutcome::Refused(ControlRefusal::Taken),
            "another account is still refused"
        );

        running.shutdown().await;
    }
}
