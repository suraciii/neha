//! The Computer's screens: desktop ownership, viewer connections, and control.
//!
//! One channel owns the desktops and screen tasks it starts. This module keeps
//! their lifecycle together: viewers and screen actions acquire a desktop under
//! the same activity state that retires it, control routes only for the session
//! the Space named, and channel teardown joins every screen before shutdown.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::screen_backend::{ScreenBackend, ScreenOutput};
use crate::{
    ActionResult, ActionStatus, ControlEvent, Desktops, DeviceFrame, HeldInput,
    MAX_SCREEN_FRAME_BYTES, SCREEN_CHANGED_WHILE_READY, ToolOutput, WirePicture,
};
use anyhow::Result;
use futures_util::{SinkExt as _, StreamExt as _};
use neha_computer::channel::{MAX_CONTROL_TEXT_BYTES, MAX_CONTROL_TEXT_CHARS};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use super::Config;
use super::channel::{
    CANCEL_GRACE, FrameContext, OUTBOUND_QUEUE_BYTES, release_bytes, socket_url, socket_url_worker,
    within_byte_budget,
};
use super::desktop_events::{DesktopControlEvent, ScreenChange, emit as emit_desktop_event};
use super::endpoints;

mod inject;
pub(super) use inject::{Injector, ScreenInput, hosted_input, local_input};

/// What keeps one Bot's desktop alive: its viewers and screen actions.
#[derive(Default)]
pub(super) struct DesktopActivity {
    /// When a viewer or a screen action last touched the desktop.
    last: Option<std::time::Instant>,
    /// The screen actions running now.
    in_flight: usize,
    /// Whether an idle check already waits for this desktop.
    reaping: bool,
    /// Which idle-check epoch owns this desktop.
    ///
    /// Each scheduled check captures the value it began with. A check whose
    /// captured value no longer matches must not stop the desktop: an eviction
    /// or a newer check has replaced the epoch it was waiting on. Without it a
    /// timer that slept through an eviction could kill the replacement desktop
    /// by name.
    generation: u64,
}

/// The state that serializes acquiring one Bot's desktop with retiring it.
///
/// A viewer or a screen action takes it before it touches the desktop, and the
/// idle check holds it from its stop decision through the stop itself: a
/// desktop cannot be retired under a caller that just acquired it, and a caller
/// that arrives while one retires waits and starts a fresh desktop afterwards.
pub(super) type DesktopState = tokio::sync::Mutex<DesktopActivity>;

/// Each Bot's desktop activity, so a desktop no one uses stops.
pub(super) type Activities = Arc<Mutex<HashMap<String, Arc<DesktopState>>>>;

/// One screen session this Computer is serving.
pub(super) struct ScreenSession {
    /// The Bot whose desktop it shows.
    bot: String,
    /// Tells the session to end.
    cancel: watch::Sender<bool>,
}

pub(super) type Screens = Arc<Mutex<HashMap<String, ScreenSession>>>;

/// The most desktops one Shared Worker keeps running at once.
///
/// One Xvnc, openbox, and Chromium set costs roughly 400-600 MiB, and a Worker
/// container is 2 GiB: Bots taking turns on screens without a bound would end
/// with the kernel killing one. Two keeps one or two Bots' screens warm without
/// that risk; a deployment can tune it with `NEHA_SCREEN_MAX_SCREENS`.
const MAX_DESKTOPS: usize = 2;

/// What a start answers when no idle desktop can make room for it.
///
/// The text is stable: it reaches the Space and the Bot as an ordinary failure,
/// so it names the condition rather than sounding like a crash.
const MAX_DESKTOPS_REACHED: &str =
    "this Computer is holding as many screens as it can; retry once another screen is idle";

/// What starting one desktop consults to keep the running count bounded.
///
/// The policy lives here, beside the viewer, hold, and activity state it reads;
/// `neha-computer` only reports which desktops run and stops the one it is told.
#[derive(Clone, Copy)]
struct DesktopCapacity<'a> {
    desktops: &'a Desktops,
    activities: &'a Activities,
    screens: &'a Screens,
    controls: &'a Controls,
    /// One channel-wide lock: two starts cannot both pass the count check.
    starts: &'a tokio::sync::Mutex<()>,
}

/// One running desktop, as the eviction policy sees it.
#[derive(Debug)]
struct DesktopCandidate {
    bot: String,
    /// When a viewer or a screen action last touched it; `None` is the oldest.
    last_active: Option<std::time::Instant>,
    watched: bool,
    held: bool,
    in_flight: usize,
}

/// What the channel does before starting one desktop.
#[derive(Debug, PartialEq, Eq)]
enum Admission {
    /// The desktop fits under the limit.
    Start,
    /// Stopping this idle desktop makes room for it.
    Evict(String),
    /// Every desktop is busy: refuse instead of risking the container.
    Refuse,
}

/// Decides how to make room for one desktop among the running ones.
///
/// The only desktop that may be stopped is the least recently active one that
/// no viewer watches, no User holds, and no screen action uses. The requested
/// desktop is never its own victim.
fn admission(
    running: usize,
    limit: usize,
    wanted: &str,
    candidates: &[DesktopCandidate],
) -> Admission {
    if running < limit {
        return Admission::Start;
    }
    let victim = candidates
        .iter()
        .filter(|candidate| {
            candidate.bot != wanted
                && !candidate.watched
                && !candidate.held
                && candidate.in_flight == 0
        })
        .min_by_key(|candidate| candidate.last_active)
        .map(|candidate| candidate.bot.clone());
    match victim {
        Some(bot) => Admission::Evict(bot),
        None => Admission::Refuse,
    }
}

impl DesktopCapacity<'_> {
    /// Makes room under the desktop limit for `bot`, unless its desktop already
    /// runs. The caller must hold `self.starts`.
    async fn make_room(&self, bot: &str) -> Result<(), String> {
        if self.desktops.address(bot).is_some() {
            return Ok(());
        }
        let running = self.desktops.running_bots();
        let candidates = self.candidates(&running, bot);
        match admission(running.len(), max_desktops(), bot, &candidates) {
            Admission::Start => Ok(()),
            Admission::Evict(victim) => self.evict(&victim).await,
            Admission::Refuse => Err(MAX_DESKTOPS_REACHED.to_owned()),
        }
    }

    /// Starts `bot`'s desktop, first making room under the desktop limit.
    ///
    /// The channel-wide lock covers the check and the start, so two viewers or
    /// actions that arrive together cannot both find room and then both start.
    /// A Bot whose desktop already runs keeps it.
    async fn admit(&self, bot: &str) -> Result<(), String> {
        let _one_start = self.starts.lock().await;
        self.make_room(bot).await?;
        self.desktops
            .display(bot)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Makes room under the desktop limit and opens `bot`'s desktop picture
    /// stream while holding the channel-wide start lock.
    ///
    /// Holding `self.starts` through `watch` serializes an attach preflight
    /// rebuild (`stop` + `ensure_locked`) with concurrent admissions, so a
    /// viewer arriving during the brief gap cannot exceed `max_desktops()`.
    async fn admit_and_watch(
        &self,
        bot: &str,
    ) -> Result<<Desktops as ScreenBackend>::Stream, String> {
        let _one_start = self.starts.lock().await;
        self.make_room(bot).await?;
        self.desktops.watch(bot).await
    }

    /// Reads the state eviction needs for every other running desktop.
    fn candidates(&self, running: &[String], wanted: &str) -> Vec<DesktopCandidate> {
        running
            .iter()
            .filter(|other| other.as_str() != wanted)
            .map(|other| {
                let (last_active, in_flight) = self.activity(other);
                DesktopCandidate {
                    bot: other.clone(),
                    last_active,
                    watched: self.watched(other),
                    held: self.held(other),
                    in_flight,
                }
            })
            .collect()
    }

    /// Returns one desktop's last activity and in-flight count.
    ///
    /// A state another task holds is not provably idle, so it reports one
    /// in-flight action and is never chosen as a victim.
    fn activity(&self, bot: &str) -> (Option<std::time::Instant>, usize) {
        let state = self
            .activities
            .lock()
            .ok()
            .and_then(|activities| activities.get(bot).cloned());
        match state {
            Some(state) => match state.try_lock() {
                Ok(activity) => (activity.last, activity.in_flight),
                Err(_) => (None, 1),
            },
            None => (None, 0),
        }
    }

    /// Whether a viewer is watching one desktop.
    fn watched(&self, bot: &str) -> bool {
        self.screens
            .lock()
            .map(|screens| screens.values().any(|session| session.bot == bot))
            .unwrap_or(true)
    }

    /// Whether a User holds one desktop, including its reconnect grace.
    fn held(&self, bot: &str) -> bool {
        self.controls
            .lock()
            .map(|controls| controls.is_held(bot))
            .unwrap_or(true)
    }

    /// Stops one idle desktop and clears its activity.
    ///
    /// The state lock is held across the stop, so a viewer or action that
    /// arrives meanwhile waits and then starts a fresh desktop under a later
    /// admission instead of using one that is being retired. The state is
    /// re-checked under the lock: a desktop that became busy is refused rather
    /// than killed.
    async fn evict(&self, bot: &str) -> Result<(), String> {
        let state = desktop_state(self.activities, bot);
        let Ok(mut activity) = state.try_lock() else {
            return Err(MAX_DESKTOPS_REACHED.to_owned());
        };
        if activity.in_flight > 0 || self.watched(bot) || self.held(bot) {
            return Err(MAX_DESKTOPS_REACHED.to_owned());
        }
        self.desktops.stop(bot).await;
        // The entry stays authoritative for this Bot: an idle check that was
        // sleeping on the old epoch must still observe the bump and retire
        // without stopping whatever desktop runs next. Removing the entry would
        // leave that timer holding a stale state it could act on.
        reset_after_eviction(&mut activity);
        drop(activity);
        Ok(())
    }
}

impl super::channel::FrameContext<'_> {
    /// The desktop-capacity view one screen action may consult.
    fn capacity(&self) -> DesktopCapacity<'_> {
        DesktopCapacity {
            desktops: self.desktops,
            activities: self.activities,
            screens: self.screens,
            controls: self.controls,
            starts: self.desktop_starts,
        }
    }
}

/// The machine's one physical screen, owned by one Space's User at a time.
///
/// A Local Computer serves several Spaces, but the display, keyboard, and
/// pointer are one machine resource. Each Space's authority can name a
/// controller independently; this gate admits one Space and refuses every
/// other claim until that Space's lease ends. The Space's own `ControlState`
/// still decides which of its sessions may drive the screen.
///
/// Every daemon of this OS user/session reaches for this machine, whatever
/// configuration directory it uses: the desktop app's private Computer home
/// and a CLI `NEHA_COMPUTER_HOME` still name one physical screen. The gate
/// holds an exclusive lock on one machine-wide file (`machine-control.lock`)
/// for as long as its Space owns the screen, so only one process can offer
/// physical control at a time. A process that cannot take the lock refuses the
/// claim instead of waiting: the User asks for control again after the owner
/// releases. Bot actions and input injection hold the same lock for their own
/// duration, so a claim cannot slip between the admission check and the action.
#[derive(Default)]
pub struct MachineControl {
    /// The Space whose User owns the machine now, and which control state
    /// claimed it.
    owner: Option<MachineOwner>,
    /// Serializes actions that touch the physical screen across Space channels.
    actions: Arc<tokio::sync::Mutex<()>>,
    /// The cross-process lock file, when a `computer run` created this gate.
    lock_path: Option<PathBuf>,
    /// The held lock file; dropping it releases the cross-process ownership.
    lock_file: Option<std::fs::File>,
}

/// Which control state's claim owns the machine.
///
/// The Space key keeps other Spaces out; the claim id lets a reconnected
/// channel of the same Space take over without letting the detached old
/// channel's drop or late settle release the new claim or its lock file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MachineOwner {
    space_key: String,
    claim_id: u64,
}

/// The next claim id every control state is given.
///
/// Ids start at 1, so 0 remains the unscoped claim the legacy `claim`/`release`
/// pair uses and a newer same-Space claim is always greater than the older one.
static NEXT_CLAIM_ID: AtomicU64 = AtomicU64::new(1);

/// Identity of one control state's machine claim.
#[derive(Debug)]
struct ClaimId(u64);

impl Default for ClaimId {
    fn default() -> Self {
        Self(NEXT_CLAIM_ID.fetch_add(1, Ordering::SeqCst).max(1))
    }
}

impl MachineControl {
    /// Creates a gate whose ownership and actions hold the machine-wide lock.
    pub fn with_lock_file(lock_path: PathBuf) -> Self {
        Self {
            lock_path: Some(lock_path),
            ..Self::default()
        }
    }

    /// Claims the machine for one Space.
    ///
    /// Another Space's claim is refused, and so is a claim while another
    /// process owns the file lock. The Space's User asks again after the owner
    /// releases. A repeated claim by the owner is idempotent.
    pub fn claim(&mut self, space_key: &str) -> bool {
        self.claim_for(space_key, 0)
    }

    /// Claims the machine for one control state's claim id.
    ///
    /// A newer claim of the same Space replaces the older one while keeping
    /// the held lock file. An older claim can never replace or release a newer
    /// one, so a detached worker's late settle or drop cannot touch the
    /// reconnected channel's ownership.
    pub(super) fn claim_for(&mut self, space_key: &str, claim_id: u64) -> bool {
        match &self.owner {
            Some(owner) if owner.space_key == space_key && owner.claim_id == claim_id => true,
            Some(owner) if owner.space_key == space_key && claim_id > owner.claim_id => {
                self.owner = Some(MachineOwner {
                    space_key: space_key.to_owned(),
                    claim_id,
                });
                true
            }
            Some(_) => false,
            None => {
                if !self.take_cross_process_lock() {
                    return false;
                }
                self.owner = Some(MachineOwner {
                    space_key: space_key.to_owned(),
                    claim_id,
                });
                true
            }
        }
    }

    /// Whether this Space owns the machine's physical screen.
    #[cfg(test)]
    pub(super) fn owns(&self, space_key: &str) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| owner.space_key == space_key)
    }

    /// Whether this exact claim owns the machine's physical screen.
    pub(super) fn owns_claim(&self, space_key: &str, claim_id: u64) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| owner.space_key == space_key && owner.claim_id == claim_id)
    }

    /// Releases this Space's ownership, if it still owns the machine.
    ///
    /// Dropping the lock file releases the cross-process lock; the OS would do
    /// the same when the process exits.
    pub fn release(&mut self, space_key: &str) {
        self.release_claim(space_key, 0);
    }

    /// Releases this exact claim's ownership, if it still owns the machine.
    pub(super) fn release_claim(&mut self, space_key: &str, claim_id: u64) {
        if self.owns_claim(space_key, claim_id) {
            self.owner = None;
            self.lock_file = None;
        }
    }

    /// Whether another Space's User owns the machine now.
    ///
    /// With no owner in this process, a held cross-process lock means another
    /// `run --space` process owns it. The probe takes and immediately drops the
    /// lock to answer; it never claims on the caller's behalf.
    pub(super) fn owned_by_other(&mut self, space_key: &str) -> bool {
        match self.owner.as_ref() {
            Some(owner) => owner.space_key != space_key,
            None => self.cross_process_lock_held(),
        }
    }

    /// Takes the cross-process lock when this gate may own it.
    fn take_cross_process_lock(&mut self) -> bool {
        if self.lock_path.is_none() || self.lock_file.is_some() {
            return true;
        }
        let Some(path) = &self.lock_path else {
            return true;
        };
        let Ok(file) = open_lock_file(path) else {
            return false;
        };
        match file.try_lock() {
            Ok(()) => {
                self.lock_file = Some(file);
                true
            }
            // Another process owns it; the User asks for control again after
            // that process releases.
            Err(std::fs::TryLockError::WouldBlock) => false,
            // A lock error we do not understand fails closed: no control.
            Err(std::fs::TryLockError::Error(_)) => false,
        }
    }

    /// Holds the cross-process machine lock for one physical action.
    ///
    /// The lock's domain is one OS user/session, not a configuration
    /// directory: the desktop app and every CLI daemon on this machine share
    /// the default lock path, and `NEHA_COMPUTER_HOME` does not create a
    /// separate physical machine. Only an explicit different OS user or
    /// session is outside the domain.
    ///
    /// Ownership already holds the file lock for as long as this process owns
    /// the screen, so an action taken by the owner needs no second lock: the
    /// file is already exclusively this process's. Any other action takes the
    /// lock for its own duration, so another process cannot claim the machine
    /// between this check and the action finishing.
    pub(super) fn begin_physical_action(&mut self) -> std::io::Result<PhysicalAction> {
        if self.lock_file.is_some() {
            return Ok(PhysicalAction::none());
        }
        let Some(path) = &self.lock_path else {
            return Ok(PhysicalAction::none());
        };
        let file = open_lock_file(path)?;
        match file.try_lock() {
            Ok(()) => Ok(PhysicalAction { file: Some(file) }),
            Err(std::fs::TryLockError::WouldBlock) => {
                Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
            }
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    /// Whether another process holds the cross-process lock now.
    fn cross_process_lock_held(&self) -> bool {
        let Some(path) = &self.lock_path else {
            return false;
        };
        let Ok(file) = open_lock_file(path) else {
            return true;
        };
        match file.try_lock() {
            Ok(()) => {
                let _ = file.unlock();
                false
            }
            Err(std::fs::TryLockError::WouldBlock) => true,
            Err(std::fs::TryLockError::Error(_)) => true,
        }
    }
}

/// Opens the cross-process machine lock without truncating another owner's file.
fn open_lock_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// The machine-level control gate every local channel shares.
pub type MachineControls = Arc<Mutex<MachineControl>>;

/// One physical action's hold on the machine's cross-process lock.
///
/// Dropping the guard (including while unwinding from a panic) releases the
/// lock, so a cancelled or failed action cannot keep another `run --space`
/// process out of the machine.
pub(super) struct PhysicalAction {
    /// The lock taken for this action, or `None` when the caller already owns
    /// the machine through its cross-process lock.
    file: Option<std::fs::File>,
}

impl PhysicalAction {
    /// An action taken while this process already owns the machine.
    fn none() -> Self {
        Self { file: None }
    }
}

impl Drop for PhysicalAction {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

/// The screens a User holds on this Computer, as the Space last stated.
///
/// The Space is the authority on control: it sends
/// [`crate::HostFrame::ControlMode`] when control changes. This Computer
/// injects input only for a controlled session. A screen is held from the claim
/// until the release or the end of the reconnect grace: while held, a Bot's
/// screen actions are refused and the desktop serving it stays up.
#[derive(Default)]
pub(super) struct ControlState {
    local: bool,
    /// This control state's identity in the machine gate, so a detached
    /// channel's drop or late settle cannot release a reconnected channel's
    /// claim or its lock file.
    claim_id: ClaimId,
    /// The Space this channel serves, so its status events name it.
    space_key: String,
    space_url: String,
    computer_id: String,
    /// The machine gate this local channel shares with every other Space.
    machine: Option<MachineControls>,
    /// Connected viewer bridges on the shared Local display.
    viewers: usize,
    local_generation: Option<u64>,
    /// The sessions the Space named as controlled.
    sessions: HashSet<String>,
    /// The session controlling each Bot's screen.
    bots: HashMap<String, String>,
    /// The Bot screens a User holds or may reconnect to. The lease outlives
    /// the viewer's connection for the reconnect grace, so a desktop a User
    /// will come back to is not reaped under them.
    leases: HashSet<String>,
    /// The handoff generation the Space last stated for each Bot's screen, by
    /// Bot.
    ///
    /// A screen-input action names the generation its reply was decided from;
    /// the Computer refuses it when the screen moved on. A Bot the Space never
    /// stated a generation for is unknown, and its actions are not refused: a
    /// channel that just started has heard no generation, and the Space checks
    /// each action itself before it sends one.
    pub(super) generations: HashMap<String, u64>,
    /// The keys and pointer buttons this Computer injected for each
    /// controlling session and has not released, by session and Bot. A screen
    /// that is given back puts up only the keys and buttons of the session
    /// that controlled it, so a watcher that closes cannot change the desktop
    /// another session is using.
    held: HashMap<String, (String, HeldInput)>,
    /// The screen input worker a real channel routes control through.
    ///
    /// `None` for a control state a test drives synchronously; the channel
    /// attaches one so its reader never blocks on an injection or a portal.
    inject: Option<inject::InjectHandle>,
}

impl ControlState {
    fn report(&self, change: ScreenChange) {
        if self.local {
            let event = change.tracing_event();
            tracing::info!(target: "neha::computer::status", event, viewers = self.viewers,
                controlled = !self.sessions.is_empty(),
                space_key = %self.space_key, space_url = %self.space_url,
                computer_id = %self.computer_id, "Local screen activity changed");
            emit_desktop_event(DesktopControlEvent::Screen {
                change,
                viewers: self.viewers,
                controlled: !self.sessions.is_empty(),
            });
        }
    }

    fn end_route(&mut self, session: &str) {
        if self.sessions.remove(session) {
            self.report(ScreenChange::ControlChanged);
        }
    }

    pub(super) fn new(local: bool) -> Self {
        let mut state = Self::default();
        state.local = local;
        state
    }

    /// Names the Space this channel serves in its status events.
    pub(super) fn with_space(mut self, config: &Config) -> Self {
        self.space_key = config.space_key.clone();
        self.space_url = config.space_url.clone();
        self.computer_id = config.computer.clone();
        self
    }

    /// Shares one machine-level control gate with every other Space.
    pub(super) fn with_machine(mut self, machine: Option<MachineControls>) -> Self {
        self.machine = machine;
        self
    }

    /// Attaches the channel's screen input worker.
    pub(super) fn attach_injector(&mut self, handle: inject::InjectHandle) {
        self.inject = Some(handle);
    }

    /// Whether no session controls a screen on this channel.
    pub(super) fn sessions_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Claims the machine for this Space, or reports another owner.
    fn claim_machine(&self) -> bool {
        match &self.machine {
            None => true,
            Some(machine) => machine
                .lock()
                .map(|mut gate| gate.claim_for(&self.space_key, self.claim_id.0))
                .unwrap_or(false),
        }
    }

    /// Releases this Space's machine ownership.
    fn release_machine(&self) {
        if let Some(machine) = &self.machine
            && let Ok(mut gate) = machine.lock()
        {
            gate.release_claim(&self.space_key, self.claim_id.0);
        }
    }

    /// Keeps the machine while a lease or a controlled session exists, and
    /// releases it when the last one ends.
    ///
    /// A viewer that disconnected inside the reconnect grace still has a
    /// lease, so the machine stays with this Space until the grace expires or
    /// the screen is explicitly released.
    fn refresh_machine(&self) {
        if !self.sessions.is_empty() || !self.leases.is_empty() {
            let _ = self.claim_machine();
        } else {
            self.release_machine();
        }
    }

    /// Whether another Space's User holds the machine now.
    fn machine_held_by_other(&self) -> bool {
        match &self.machine {
            None => false,
            Some(machine) => machine
                .lock()
                .map(|mut gate| gate.owned_by_other(&self.space_key))
                .unwrap_or(true),
        }
    }

    /// Holds the machine's cross-process lock for one Bot screen action.
    ///
    /// The in-process action mutex serializes local channels; this lock also
    /// excludes another `run --space` process for the action's duration, so a
    /// machine claimed after the check cannot receive input while this action
    /// still touches the screen.
    pub(super) fn begin_physical_action(controls: &Controls) -> Result<PhysicalAction, String> {
        let mut state = controls
            .lock()
            .map_err(|_| "control state unavailable".to_owned())?;
        state.physical_action()
    }

    /// Holds the machine's cross-process lock for one physical action.
    fn physical_action(&mut self) -> Result<PhysicalAction, String> {
        match &self.machine {
            None => Ok(PhysicalAction::none()),
            Some(machine) => {
                let mut gate = machine
                    .lock()
                    .map_err(|_| "machine control unavailable".to_owned())?;
                gate.begin_physical_action()
                    .map_err(|_| PHYSICAL_SCREEN_BUSY.to_owned())
            }
        }
    }

    /// Whether input from this Space may reach the machine now.
    ///
    /// A worker has no shared machine and needs no gate. A local channel that
    /// does not own the machine refuses input: the Space on the other side may
    /// already believe its User controls the screen.
    fn may_inject(&self) -> bool {
        match &self.machine {
            None => true,
            Some(machine) => machine
                .lock()
                .map(|gate| gate.owns_claim(&self.space_key, self.claim_id.0))
                .unwrap_or(false),
        }
    }

    pub(super) async fn order_local_action(
        controls: &Controls,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let actions = {
            let state = controls.lock().expect("control state");
            if !state.local {
                return None;
            }
            let machine = state.machine.as_ref()?;
            let gate = machine.lock().expect("machine control");
            Arc::clone(&gate.actions)
        };
        Some(actions.lock_owned().await)
    }

    /// Holds the same local action ordering as [`order_local_action`] from a
    /// blocking thread.
    ///
    /// The screen input worker is a plain OS thread, so it drives the async
    /// lock through the channel's runtime handle. Without a runtime (a unit
    /// test with no machine gate) there is nothing to order.
    pub(super) fn order_local_action_blocking(
        controls: &Controls,
        runtime: Option<&tokio::runtime::Handle>,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let actions = {
            let state = controls.lock().expect("control state");
            if !state.local {
                return None;
            }
            let machine = state.machine.as_ref()?;
            let gate = machine.lock().expect("machine control");
            Arc::clone(&gate.actions)
        };
        runtime.map(|runtime| runtime.block_on(actions.lock_owned()))
    }

    /// Records what the Space said about one session's screen.
    ///
    /// Returns the session whose routed input this change ends: the session
    /// that released, expired, or moved, or the one a newer session replaced.
    /// What that session still holds down is owed a release then; a stale
    /// release from a session a newer one replaced changes nothing and owes
    /// nothing. Another session's held input is never touched.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set(
        &mut self,
        session: &str,
        bot: &str,
        controlled: bool,
        held: bool,
        generation: u64,
    ) -> Option<String> {
        self.set_inner(session, bot, controlled, held, generation, true)
    }

    /// Records a control notice without settling machine ownership.
    ///
    /// Production callers close a Wayland portal session (when no controller
    /// remains) while this channel still owns the machine, and only settle
    /// ownership afterwards. Settling before the close would let another
    /// Space claim the machine and start input on the same still-open portal
    /// session in the gap.
    fn set_deferring_machine_settle(
        &mut self,
        session: &str,
        bot: &str,
        controlled: bool,
        held: bool,
        generation: u64,
    ) -> Option<String> {
        self.set_inner(session, bot, controlled, held, generation, false)
    }

    fn set_inner(
        &mut self,
        session: &str,
        bot: &str,
        controlled: bool,
        held: bool,
        generation: u64,
        settle_machine: bool,
    ) -> Option<String> {
        // Every notice states the current generation, whatever it says about
        // control: a newer one is the truth input is judged against.
        if self.local {
            self.local_generation = Some(generation);
        } else {
            self.generations.insert(bot.to_owned(), generation);
        }
        if controlled {
            // Another Space's User (or another `run --space` process) owns the
            // physical machine. Refuse the control request outright: no
            // session is added and no input routes. The User asks again after
            // the owner releases.
            if !self.claim_machine() {
                self.report(ScreenChange::ControlChanged);
                return None;
            }
            // A newer session that takes the Bot over replaces the old one,
            // which stops routing input: nothing else ever names it again.
            let replaced = self
                .bots
                .insert(bot.to_owned(), session.to_owned())
                .filter(|previous| previous != session);
            if let Some(previous) = &replaced {
                self.sessions.remove(previous);
            }
            self.sessions.insert(session.to_owned());
            self.report(ScreenChange::ControlChanged);
            // Controlling a screen holds it; a claim after a grace keeps it.
            self.leases.insert(bot.to_owned());
            return replaced;
        }
        let removed = self.sessions.remove(session);
        if removed {
            self.report(ScreenChange::ControlChanged);
        }
        // A newer session may hold the Bot already: only the session that
        // reported the control clears it, so an old session's release does
        // not hand the screen back under a newer holder.
        let ended = self
            .bots
            .get(bot)
            .filter(|holder| *holder == session)
            .cloned();
        if ended.is_some() {
            self.bots.remove(bot);
        }
        if held {
            // The viewer left, but the screen still belongs to its User until
            // the release or the end of the grace.
            self.leases.insert(bot.to_owned());
        } else if !self.bots.contains_key(bot) {
            // A released or expired screen goes back to its Bots. A lease a
            // newer holder owns stays theirs.
            self.leases.remove(bot);
        }
        // When the ending session still holds keys or buttons down, the
        // caller releases them before ownership goes; otherwise settle the
        // machine here.
        let owed = ended
            .as_ref()
            .is_some_and(|session| self.held.contains_key(session));
        if !owed && settle_machine {
            self.refresh_machine();
        }
        ended
    }

    /// Whether input from one session reaches one Bot's screen.
    fn routes(&self, session: &str, bot: &str) -> bool {
        self.sessions.contains(session) && self.bots.get(bot).is_some_and(|held| held == session)
    }

    /// Whether a User holds one Bot's screen, or will reconnect to it inside
    /// the grace.
    pub(super) fn is_held(&self, bot: &str) -> bool {
        // Another Space's User owns the machine's physical screen: this
        // Space's Bot must wait even when this channel itself holds nothing.
        self.machine_held_by_other()
            || (self.local && !self.leases.is_empty())
            || self.leases.contains(bot)
            || self.bots.contains_key(bot)
    }

    /// The handoff generation the Space last stated for one Bot's screen.
    fn generation(&self, bot: &str) -> Option<u64> {
        self.local_generation
            .or_else(|| self.generations.get(bot).copied())
    }

    /// Records one key or button this Computer injected for one session's
    /// screen.
    ///
    /// Only a press and a release hold or let go of anything, so pointer
    /// motion, wheel turns, and a text submission record nothing.
    fn record_input(&mut self, session: &str, bot: &str, event: ControlEvent) {
        match &event {
            ControlEvent::Key { .. } | ControlEvent::Button { .. } => {
                self.held
                    .entry(session.to_owned())
                    .or_insert_with(|| (bot.to_owned(), HeldInput::default()))
                    .1
                    .record(event);
            }
            ControlEvent::Pointer { .. }
            | ControlEvent::Wheel { .. }
            | ControlEvent::Text { .. } => {}
        }
    }

    /// Forgets and returns what one session's screen holds down, so the caller
    /// can put it up. No other session's input is touched.
    fn release_input(&mut self, session: &str) -> Option<(String, HeldInput)> {
        self.held.remove(session)
    }

    /// Forgets and returns what every session holds down, for a channel that
    /// is ending.
    fn release_all_input(&mut self) -> Vec<(String, HeldInput)> {
        self.held.drain().map(|(_, entry)| entry).collect()
    }
}

impl Drop for ControlState {
    fn drop(&mut self) {
        // A channel that ends abnormally (a panic or an aborted task) still
        // drops its control state: never leave this Space's machine claim and
        // lock file behind for every later owner.
        self.release_machine();
    }
}

/// The screens a User holds, shared by the channel's reader and its worker.
pub(super) type Controls = Arc<Mutex<ControlState>>;

/// The bridge owns its status through cancellation and task abort as well as EOF.
struct LocalViewer<'a>(&'a Controls);

impl<'a> LocalViewer<'a> {
    fn opened(controls: &'a Controls) -> Self {
        let mut state = controls.lock().expect("control state");
        state.viewers += 1;
        state.report(ScreenChange::Opened);
        Self(controls)
    }
}

impl Drop for LocalViewer<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock().expect("control state");
        state.viewers -= 1;
        state.report(ScreenChange::Closed);
    }
}

/// The screen tasks that ended on their own, kept until the channel joins
/// them: a task is never detached from the channel that owns it.
pub(super) type Draining = Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>;

/// What a Bot's screen action reports while a User holds the screen.
///
/// The action touches nothing: the picture the Bot saw went stale when the
/// User took over, and its input would race the User's.
const USER_USING_SCREEN: &str = "the User is using the screen right now";

/// What a Local Computer reports when another process holds the machine.
///
/// The local copy is refused before it touches the screen; the Space learns a
/// local status, never the other Space's identity or configuration.
const PHYSICAL_SCREEN_BUSY: &str = "the machine's screen is busy in another Computer process";

/// Runs one action on a Bot's screen.
///
/// The screen is the Computer's own desktop for that Bot, so the daemon drives
/// it directly: a picture for the Model, and pointer motion the desktop's
/// clients see as a real one.
///
/// Returns the action's result and the picture that belongs to it. Only a
/// screenshot may return a picture; building it into the result is what keeps a
/// picture and its answer together.
async fn screen_action(
    context: FrameContext<'_>,
    bot: &str,
    bot_folder: &str,
    command: &crate::screen_driver::ScreenCommand,
) -> (
    ActionResult,
    Option<WirePicture>,
    Option<neha::computer::WindowPreview>,
) {
    if command.is_browser() && !context.worker {
        return (
            ActionResult::failed("browser tools run only on a Hosted Computer's Worker desktop"),
            None,
            None,
        );
    }
    // A screen input can change the page or its viewport under a semantic
    // browser snapshot, so the next browser command must re-snapshot. Browser
    // commands manage their own snapshot validity.
    if context.worker && !command.is_browser() && command.is_input() {
        context.desktops.invalidate_browser_snapshot(bot);
    }
    let output = if context.worker {
        context
            .desktops
            .perform_with_folder(bot, Some(bot_folder), command)
            .await
    } else {
        context.local_apps.perform(bot, command).await
    };
    match output {
        Ok(ScreenOutput::Picture(picture)) => screenshot_result(picture),
        Ok(ScreenOutput::Text(text)) => {
            (ActionResult::succeeded(ToolOutput::full(text)), None, None)
        }
        Ok(ScreenOutput::Observation {
            text,
            picture,
            preview,
        }) => {
            let wire = picture.as_ref().map(wire_picture);
            (
                ActionResult::succeeded(ToolOutput::full(text)),
                wire,
                preview,
            )
        }
        Err(reason) => (ActionResult::failed(reason), None, None),
    }
}

/// Encodes one picture for the action result that carries it.
pub(super) fn wire_picture(picture: &crate::Picture) -> WirePicture {
    neha_computer::picture::wire_picture(picture)
}

/// Builds the result and wire picture for one ready screenshot.
fn screenshot_result(
    picture: crate::Picture,
) -> (
    ActionResult,
    Option<WirePicture>,
    Option<neha::computer::WindowPreview>,
) {
    let wire = wire_picture(&picture);
    let output = ToolOutput::full(format!(
        "screenshot {}x{} ({} bytes)",
        picture.width,
        picture.height,
        picture.bytes.len()
    ));
    (ActionResult::succeeded(output), Some(wire), None)
}

/// Answers one screen action, enforcing control and generation before it
/// touches the desktop and keeping that desktop alive until it finishes.
pub(super) async fn execute_screen_action(
    context: FrameContext<'_>,
    id: u64,
    bot: &str,
    bot_folder: &str,
    command: &crate::screen_driver::ScreenCommand,
    screen_generation: Option<u64>,
) -> DeviceFrame {
    let _ordering = ControlState::order_local_action(context.controls).await;
    // A User holding the screen pauses the Bot: its input would race the
    // User's, and the picture it acts on is out of date. The action is
    // refused before it touches the desktop.
    if context
        .controls
        .lock()
        .map(|controls| controls.is_held(bot))
        .unwrap_or(false)
    {
        return DeviceFrame::Result {
            id,
            status: ActionStatus::Failed,
            output: ToolOutput::full(USER_USING_SCREEN),
            picture: None,
            ui_preview: None,
        };
    }
    // A screen that changed hands after the reply's decision moved its
    // generation: the coordinates were chosen on a screen the User changed,
    // so the action is refused before it touches the desktop and the run looks
    // again. Only an input action names the generation it was decided from; a
    // screenshot or a wait stays available for the fresh look.
    if command.is_input() && screen_input_is_stale(context.controls, bot, screen_generation) {
        return DeviceFrame::Result {
            id,
            status: ActionStatus::Failed,
            output: ToolOutput::full(SCREEN_CHANGED_WHILE_READY),
            picture: None,
            ui_preview: None,
        };
    }
    // Admission is settled; now hold the cross-process machine lock for the
    // whole physical part of the action. A failure here is a refusal before
    // the screen is touched, never a partial action.
    let _physical = if context.worker {
        None
    } else {
        match ControlState::begin_physical_action(context.controls) {
            Ok(guard) => Some(guard),
            Err(reason) => {
                return DeviceFrame::Result {
                    id,
                    status: ActionStatus::Failed,
                    output: ToolOutput::full(reason),
                    picture: None,
                    ui_preview: None,
                };
            }
        }
    };
    if !context.worker
        && let Err(reason) = crate::screen_backend::LocalScreen::from_environment()
            .release_held(&mut HeldInput::default())
    {
        return DeviceFrame::Result {
            id,
            status: ActionStatus::Failed,
            output: ToolOutput::full(reason),
            picture: None,
            ui_preview: None,
        };
    }
    // A screen action is Bot activity: the desktop must not stop under it, and
    // the action postpones the idle stop. The action counts as running before
    // it acquires the desktop and until after it is done.
    reclaim_screen_tasks(context.draining);
    let activity = ScreenActionGuard::begin(context, bot).await;
    // The action counts as in flight before admission, so its own desktop is
    // never the one evicted to make room for it.
    if context.worker
        && let Err(reason) = context.capacity().admit(bot).await
    {
        activity.finish().await;
        return DeviceFrame::Result {
            id,
            status: ActionStatus::Failed,
            output: ToolOutput::full(reason),
            picture: None,
            ui_preview: None,
        };
    }
    let (result, picture, ui_preview) = screen_action(context, bot, bot_folder, command).await;
    activity.finish().await;
    DeviceFrame::Result {
        id,
        status: result.status,
        output: result.output,
        picture,
        ui_preview,
    }
}

/// Starts serving one screen session to the viewer the Space named.
///
/// The frame that asked for it is not the connection: the Computer opens its
/// own connection to the Space for the picture, so a screen never shares the
/// control channel and one slow viewer cannot hold up a run.
#[allow(clippy::too_many_arguments)]
pub(super) fn open_screen(
    context: FrameContext<'_>,
    screens: &Screens,
    draining: &Draining,
    answers: &mpsc::Sender<(String, usize)>,
    outbound_bytes: &Arc<AtomicUsize>,
    channel_stop: &watch::Receiver<bool>,
    session: String,
    bot: String,
    work: Option<super::work::WorkGuard>,
) {
    let (cancel, cancelled) = watch::channel(false);
    let mut channel_stop = channel_stop.clone();
    let config = context.config.clone();
    let worker = context.worker;
    let desktops = Arc::clone(context.desktops);
    let activities = Arc::clone(context.activities);
    let controls = Arc::clone(context.controls);
    let starts = Arc::clone(context.desktop_starts);
    let screens = Arc::clone(screens);
    let draining = Arc::clone(draining);
    let answers = answers.clone();
    let outbound_bytes = Arc::clone(outbound_bytes);
    let serving = {
        let session = session.clone();
        let bot = bot.clone();
        let screens = Arc::clone(&screens);
        async move {
            let _work = work;
            // A viewer is activity: a desktop no one watches and no Bot works
            // on stops; one being watched never does. The touch comes before
            // the desktop is acquired, and under the state lock the idle check
            // retires under, so a viewer never attaches to a desktop that is
            // being stopped.
            if worker {
                touch_desktop(&activities, &bot).await;
            }
            let capacity = DesktopCapacity {
                desktops: &desktops,
                activities: &activities,
                screens: &screens,
                controls: &controls,
                starts: &starts,
            };
            let (outcome, _picture_socket) = serve_screen(
                &config,
                (!worker).then_some(&controls),
                &capacity,
                &session,
                &bot,
                cancelled,
                &mut channel_stop,
            )
            .await;
            // The viewer's connection ended, whatever the Space told it: the
            // keys and buttons that viewer still holds go up before the
            // desktop keeps serving in the grace. A watcher holds none, so
            // this cannot release the controller's chord.
            if let Err(reason) = viewer_departed(&desktops, &controls, &session) {
                // The input worker already raised its fatal signal for the
                // channel; the reader will stop and release this viewer's
                // held input during teardown.
                tracing::warn!(%reason, "a viewer release could not be queued");
            }
            let frame = screen_finished(session.clone(), outcome);
            // The viewer's departure is the desktop's last activity, and it is
            // recorded before the viewer leaves the map: an idle check that is
            // already waiting must measure the interval from now, not from when
            // the viewer arrived, and it must never see zero viewers beside an
            // old timestamp. A viewer that reloads then reopens the same screen
            // instead of paying a cold start again.
            if worker {
                touch_desktop(&activities, &bot).await;
            }
            if let Ok(mut screens) = screens.lock() {
                screens.remove(&session);
            }
            if worker {
                schedule_idle_stop(
                    &activities,
                    &desktops,
                    &screens,
                    &controls,
                    &bot,
                    &channel_stop,
                )
                .await;
            }
            // The frame is small and the Space needs it to tell a viewer why
            // its screen stopped; a full queue drops it rather than blocking.
            if let Ok(text) = serde_json::to_string(&frame) {
                let size = text.len();
                if within_byte_budget(&outbound_bytes, OUTBOUND_QUEUE_BYTES, size)
                    && answers.try_send((text, size)).is_err()
                {
                    release_bytes(&outbound_bytes, size);
                }
            }
            // Keep the picture socket alive until `ScreenFailed` /
            // `ScreenStopped` is queued on the control channel so its EOF does
            // not race ahead of the control-channel diagnosis.
            drop(_picture_socket);
        }
    };
    // Register the viewer before its task runs: the capacity policy protects a
    // watched desktop from eviction, so the entry must exist before the task
    // can start or acquire one.
    if let Ok(mut screens) = screens.lock()
        && let Some(previous) = screens.insert(session.clone(), ScreenSession { bot, cancel })
    {
        let _ = previous.cancel.send(true);
    }
    let handle = tokio::spawn(serving);
    // The channel keeps every screen task until it joins them, so a task can
    // never outlive the channel that owns its desktop. A handle for a task that
    // already ended is reclaimed here, so a channel that served many views does
    // not keep a dead handle per view until the channel ends.
    retain_screen_task(&draining, handle);
}

/// How long a Bot's desktop stays up after its last viewer or screen action.
///
/// Five minutes keeps a desktop warm when somebody closes a screen and reopens
/// it shortly after; `NEHA_SCREEN_IDLE_SECONDS` can tune it for tests.
const SCREEN_IDLE_STOP: Duration = Duration::from_secs(300);

/// Returns how long an idle desktop stays up, read once per process.
fn screen_idle_stop() -> Duration {
    static VALUE: OnceLock<Duration> = OnceLock::new();
    *VALUE.get_or_init(|| {
        std::env::var("NEHA_SCREEN_IDLE_SECONDS")
            .ok()
            .and_then(|value| idle_seconds(&value))
            .unwrap_or(SCREEN_IDLE_STOP)
    })
}

/// Returns the most desktops this process keeps, read once per process.
fn max_desktops() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        std::env::var("NEHA_SCREEN_MAX_SCREENS")
            .ok()
            .and_then(|value| desktop_limit(&value))
            .unwrap_or(MAX_DESKTOPS)
    })
}

/// Parses a positive number of seconds; zero and unusable values keep the default.
///
/// Zero is rejected because an idle check that sleeps for no time would spin
/// while a viewer or a held screen keeps the desktop up.
fn idle_seconds(value: &str) -> Option<Duration> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
}

/// Parses a positive desktop limit; zero and unusable values keep the default.
fn desktop_limit(value: &str) -> Option<usize> {
    value
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|limit| *limit > 0)
}

/// Whether a desktop may stop now.
///
/// A viewer keeps it up, a screen a User holds keeps it up even while its
/// viewer reconnects inside the grace, a screen action in flight keeps it up,
/// and so does activity inside the idle interval: a Bot that is still working
/// gets no fresh desktop under it.
fn desktop_may_stop(
    activity: Option<&DesktopActivity>,
    watched: bool,
    held: bool,
    now: std::time::Instant,
) -> bool {
    if watched || held {
        return false;
    }
    let Some(activity) = activity else {
        return true;
    };

    activity.in_flight == 0
        && activity
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= screen_idle_stop())
}

/// Returns one Bot's desktop state, creating it when the Bot first touches its
/// screen.
fn desktop_state(activities: &Activities, bot: &str) -> Arc<DesktopState> {
    let mut activities = activities
        .lock()
        .expect("the activity table is not poisoned");
    Arc::clone(activities.entry(bot.to_owned()).or_default())
}

/// Marks a desktop as touched, so a pending idle check leaves it up.
///
/// The touch takes the same state lock as the idle check's retirement, so an
/// acquisition and a retirement cannot interleave.
async fn touch_desktop(activities: &Activities, bot: &str) {
    let state = desktop_state(activities, bot);
    let mut activity = state.lock().await;
    activity.last = Some(std::time::Instant::now());
}

/// Marks one screen action as running and returns its desktop's state.
async fn begin_screen_action(activities: &Activities, bot: &str) -> Arc<DesktopState> {
    let state = desktop_state(activities, bot);
    let mut activity = state.lock().await;
    activity.in_flight += 1;
    activity.last = Some(std::time::Instant::now());
    drop(activity);

    state
}

/// Parameters needed to schedule a Bot's desktop idle stop after an action.
struct IdleStop {
    activities: Activities,
    desktops: Arc<Desktops>,
    screens: Screens,
    controls: Controls,
    bot: String,
    stop: watch::Receiver<bool>,
}

/// Decrements a Bot's in-flight screen action count and ensures idle-stop
/// scheduling still runs even when the action future is dropped mid-flight.
struct ScreenActionGuard {
    state: Option<Arc<DesktopState>>,
    idle_stop: Option<IdleStop>,
}

impl ScreenActionGuard {
    async fn begin(context: FrameContext<'_>, bot: &str) -> Self {
        let state = begin_screen_action(context.activities, bot).await;
        let idle_stop = context.stop.map(|stop| IdleStop {
            activities: Arc::clone(context.activities),
            desktops: Arc::clone(context.desktops),
            screens: Arc::clone(context.screens),
            controls: Arc::clone(context.controls),
            bot: bot.to_owned(),
            stop: stop.clone(),
        });
        Self {
            state: Some(state),
            idle_stop,
        }
    }

    async fn finish(mut self) {
        if let Some(state) = self.state.as_ref() {
            // Keep `self.state` armed across the await so dropping `finish`
            // while waiting on the lock still decrements `in_flight`.
            end_screen_action(state).await;
            self.state = None;
        }
        if let Some(idle) = self.idle_stop.as_ref() {
            schedule_idle_stop(
                &idle.activities,
                &idle.desktops,
                &idle.screens,
                &idle.controls,
                &idle.bot,
                &idle.stop,
            )
            .await;
            self.idle_stop = None;
        }
    }
}

impl Drop for ScreenActionGuard {
    fn drop(&mut self) {
        let pending_state = self.state.take().and_then(|state| {
            if let Ok(mut activity) = state.try_lock() {
                activity.in_flight = activity.in_flight.saturating_sub(1);
                activity.last = Some(std::time::Instant::now());
                None
            } else {
                Some(state)
            }
        });
        let idle_stop = self.idle_stop.take();
        if (pending_state.is_some() || idle_stop.is_some())
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                if let Some(state) = pending_state {
                    end_screen_action(&state).await;
                }
                if let Some(idle) = idle_stop {
                    schedule_idle_stop(
                        &idle.activities,
                        &idle.desktops,
                        &idle.screens,
                        &idle.controls,
                        &idle.bot,
                        &idle.stop,
                    )
                    .await;
                }
            });
        }
    }
}

/// Marks one screen action as finished.
async fn end_screen_action(state: &DesktopState) {
    let mut activity = state.lock().await;
    activity.in_flight = activity.in_flight.saturating_sub(1);
    activity.last = Some(std::time::Instant::now());
}

/// What one idle-check pass decided.
#[derive(Debug, PartialEq, Eq)]
enum IdleCheck {
    /// The desktop was idle and has been stopped.
    Retired,
    /// The desktop is busy, or the interval has not passed; look again later.
    Wait,
    /// A newer check or an eviction owns this desktop's epoch now.
    Stale,
}

/// Starts one idle-check epoch and returns its generation.
///
/// One check per desktop is enough: `reaping` stays set while the check waits,
/// and a second caller only records that it arrived. A desktop whose entry was
/// cleared by an eviction starts a fresh epoch here.
fn begin_idle_check(activity: &mut DesktopActivity) -> Option<u64> {
    if activity.reaping {
        return None;
    }
    activity.reaping = true;
    activity.generation = activity.generation.wrapping_add(1);
    Some(activity.generation)
}

/// Resets one desktop's activity after an eviction and starts a new epoch.
///
/// The bump is what retires a check that was already sleeping on the old
/// epoch: its captured generation no longer matches, so it exits without
/// stopping the desktop that replaced the evicted one.
fn reset_after_eviction(activity: &mut DesktopActivity) {
    activity.last = None;
    activity.in_flight = 0;
    activity.reaping = false;
    activity.generation = activity.generation.wrapping_add(1);
}

/// Retires one Bot's desktop when it is idle, if `stop` ends it.
///
/// The state lock is held from the stop decision through the stop itself: a
/// viewer or an action that arrives meanwhile waits, so it acquires the desktop
/// only after the old one is gone and starts a fresh one instead of having the
/// running one stopped underneath it. The entry is reset before the lock is
/// released, so the fresh desktop starts its own idle interval.
///
/// A check whose captured epoch was replaced by an eviction or a newer check
/// is stale: it stops nothing, because the desktop under this Bot is no longer
/// the one it was waiting to retire.
async fn retire_desktop_if_idle<F>(
    state: &DesktopState,
    generation: u64,
    watched: bool,
    held: bool,
    stop: F,
) -> IdleCheck
where
    F: std::future::Future<Output = ()>,
{
    let mut activity = state.lock().await;
    if activity.generation != generation {
        return IdleCheck::Stale;
    }
    if !desktop_may_stop(Some(&activity), watched, held, std::time::Instant::now()) {
        return IdleCheck::Wait;
    }
    stop.await;
    activity.last = None;
    activity.in_flight = 0;
    activity.reaping = false;

    IdleCheck::Retired
}

/// Schedules the idle check of one desktop, unless one already waits.
///
/// One check per desktop is enough: it re-reads the timestamps when it wakes,
/// so a viewer or an action that arrived meanwhile keeps the desktop up. The
/// check ends with the channel that owns the desktop.
async fn schedule_idle_stop(
    activities: &Activities,
    desktops: &Arc<Desktops>,
    screens: &Screens,
    controls: &Controls,
    bot: &str,
    stop: &watch::Receiver<bool>,
) {
    let state = desktop_state(activities, bot);
    let generation = {
        let mut activity = state.lock().await;
        let Some(generation) = begin_idle_check(&mut activity) else {
            return;
        };
        generation
    };
    let desktops = Arc::clone(desktops);
    let screens = Arc::clone(screens);
    let controls = Arc::clone(controls);
    let bot = bot.to_owned();
    let mut stop = stop.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.changed() => return,
                _ = tokio::time::sleep(screen_idle_stop()) => {}
            }
            let watched = screens
                .lock()
                .map(|screens| screens.values().any(|session| session.bot == bot))
                .unwrap_or(false);
            // A screen a User holds stays up through the reconnect grace: the
            // Space said so with the control's `held` truth.
            let held = controls
                .lock()
                .map(|controls| controls.is_held(&bot))
                .unwrap_or(false);
            let stopping = desktops.stop(&bot);
            match retire_desktop_if_idle(&state, generation, watched, held, stopping).await {
                IdleCheck::Retired | IdleCheck::Stale => return,
                IdleCheck::Wait => {}
            }
        }
    });
}

/// Forgets the screen tasks that already ended.
///
/// A viewer's task ends when the viewer leaves; its handle otherwise waits in
/// the channel until the channel ends. Dropping a finished task's handle is its
/// join, and every running task still keeps the channel's abort/join guarantee
/// at teardown.
fn reclaim_screen_tasks(draining: &Draining) {
    if let Ok(mut draining) = draining.lock() {
        draining.retain(|task| !task.is_finished());
    }
}

/// Keeps one screen task's handle, forgetting the ones that already ended
/// first.
fn retain_screen_task(draining: &Draining, handle: tokio::task::JoinHandle<()>) {
    if let Ok(mut draining) = draining.lock() {
        draining.retain(|task| !task.is_finished());
        draining.push(handle);
    }
}

/// Ends one screen session, if it is still being served.
///
/// The signal is all this does. The serving task removes its own entry after
/// it records the departure as the desktop's last activity, so a viewer is
/// never absent from the map while an already-waiting idle check still sees an
/// old timestamp: a reload cannot lose the desktop under it.
pub(super) fn close_screen(screens: &Screens, session: &str) {
    if let Ok(screens) = screens.lock()
        && let Some(ended) = screens.get(session)
    {
        let _ = ended.cancel.send(true);
    }
}

/// Queues one viewer input event for the channel's screen input worker.
///
/// The reader never injects synchronously: even a long text submission is
/// handled by the worker, which checks its cancellation flag between batches
/// or characters. Returns the refusal reason when the queue is full or
/// stopped; the reader reports that as one rejected event.
pub(super) fn submit_control_event(
    controls: &Controls,
    session: &str,
    bot: &str,
    event: ControlEvent,
) -> Result<(), String> {
    if let ControlEvent::Text { text } = &event
        && (text.chars().count() > MAX_CONTROL_TEXT_CHARS || text.len() > MAX_CONTROL_TEXT_BYTES)
    {
        // The bounds keep one submission from pinning the input path. The
        // event is refused whole; its text is never echoed in the reason.
        return Err("text input exceeds the channel limit".to_owned());
    }
    let injector = controls
        .lock()
        .ok()
        .and_then(|state| state.inject.clone())
        .ok_or_else(|| "the screen input executor is not attached".to_owned())?;
    injector.event(session.to_owned(), bot.to_owned(), event)
}

/// The sessions whose in-flight input a control notice must cancel now.
///
/// A release or a move cancels the session it names; a newer session taking a
/// Bot over also cancels the session it replaced. A restatement of the same
/// session's control (a generation update after a resolution change) changes
/// no holder and cancels nothing, so typing is not interrupted.
fn control_notice_cancels(
    controls: &Controls,
    session: &str,
    bot: &str,
    controlled: bool,
) -> Vec<String> {
    let Ok(state) = controls.lock() else {
        return vec![session.to_owned()];
    };
    let mut cancelled = Vec::new();
    if controlled {
        match state.bots.get(bot) {
            Some(holder) if holder == session => {}
            Some(holder) => {
                cancelled.push(holder.clone());
                cancelled.push(session.to_owned());
            }
            None => cancelled.push(session.to_owned()),
        }
    } else {
        cancelled.push(session.to_owned());
    }
    cancelled
}

/// Applies one control notice from the Space to the state input is injected
/// from.
///
/// On a real channel the notice is queued for the screen input worker after
/// the reader raises cancellation for the sessions it ends; the reader never
/// waits behind an injection or a portal call. A test's control state with no
/// worker applies the notice in place and returns the releases it put up.
///
/// Returns the releases the screen is owed when the notice ends its control: a
/// release, an expiry, a move, or a newer session taking the screen over. The
/// channel's worker drops them; a test sees what went up. An error means the
/// notice could not be queued: the channel must stop instead of continuing
/// with a stale control route.
pub(super) fn apply_control_mode(
    desktops: &Desktops,
    controls: &Controls,
    session: &str,
    bot: &str,
    controlled: bool,
    held: bool,
    generation: u64,
) -> Result<Vec<ControlEvent>, String> {
    // Taking or leaving control can change what the page shows or where its
    // controls sit; a semantic browser snapshot taken before that is stale.
    desktops.invalidate_browser_snapshot(bot);
    let injector = controls.lock().ok().and_then(|state| state.inject.clone());
    if let Some(injector) = injector {
        for cancelled in control_notice_cancels(controls, session, bot, controlled) {
            injector.cancel(&cancelled);
        }
        injector.control_mode(
            session.to_owned(),
            bot.to_owned(),
            controlled,
            held,
            generation,
        )?;
        return Ok(Vec::new());
    }
    let ended = controls.lock().ok().and_then(|mut controls| {
        controls.set_deferring_machine_settle(session, bot, controlled, held, generation)
    });
    match ended {
        Some(ended) => Ok(release_session(desktops, controls, &ended)),
        None => {
            if !controlled && !held && local_session_idle(controls) {
                warn_close(
                    crate::screen_backend::LocalScreen::from_environment().close_input_session(),
                );
            }
            settle_machine(controls);
            Ok(Vec::new())
        }
    }
}

/// Applies one control notice inside the input worker and returns the releases
/// it put up.
pub(super) fn apply_control_notice_now(
    input: &dyn ScreenInput,
    controls: &Controls,
    session: &str,
    bot: &str,
    controlled: bool,
    held: bool,
    generation: u64,
) -> Vec<ControlEvent> {
    let ended = controls.lock().ok().and_then(|mut state| {
        state.set_deferring_machine_settle(session, bot, controlled, held, generation)
    });
    match ended {
        Some(ended) => release_session_with(input, controls, &ended),
        None => {
            // A release or grace expiry that names a session no longer
            // holding the screen still retries a previously unconfirmed
            // session close once no active controller remains.
            if !controlled && !held && local_session_idle(controls) {
                warn_close(input.close_input_session(input.session_epoch()));
            }
            settle_machine(controls);
            Vec::new()
        }
    }
}

/// Whether a screen-input action names a generation the screen left behind.
///
/// The Space states the generation with the action; the Computer compares it
/// with the one its last control notice carried.
fn screen_input_is_stale(controls: &Controls, bot: &str, screen_generation: Option<u64>) -> bool {
    let known = controls
        .lock()
        .ok()
        .and_then(|controls| controls.generation(bot));

    crate::screen_input_is_stale(known, screen_generation)
}

/// Puts up every key and button one controlling session holds down, and
/// forgets them.
///
/// A screen is given back when its control is released, expires, or moves, and
/// when its session ends. The releases this sends are what the desktop owes a
/// viewer that never sent them: a held modifier or button would otherwise turn
/// the Bot's next action into part of the User's chord. A watcher that never
/// controlled the screen holds nothing and owes nothing, so closing it cannot
/// change the desktop the controller is using. A desktop that is not running
/// has nothing to release.
///
/// Returns the releases it put up, so a caller — and a test — can see what was
/// still down.
fn release_session(desktops: &Desktops, controls: &Controls, session: &str) -> Vec<ControlEvent> {
    let (released, local) = match controls.lock() {
        Ok(mut state) => {
            state.end_route(session);
            let released = state.release_input(session);
            (released, state.local)
        }
        Err(_) => return Vec::new(),
    };
    let releases = match released {
        Some((bot, mut held)) => {
            if local {
                if let Err(reason) =
                    crate::screen_backend::LocalScreen::from_environment().release_held(&mut held)
                {
                    tracing::warn!(%reason, "Local releases pending");
                }
                Vec::new()
            } else {
                let releases = held.releases();
                if !releases.is_empty()
                    && let Err(reason) = desktops.inject(&bot, &releases)
                {
                    tracing::warn!(%reason, "screen releases refused");
                }
                releases
            }
        }
        None => Vec::new(),
    };
    // The route and any held input are gone; close the portal session while
    // this channel still owns the machine, and only then settle ownership so
    // another Space cannot claim and reuse the same open portal session in
    // the gap.
    if local_session_idle(controls) {
        warn_close(crate::screen_backend::LocalScreen::from_environment().close_input_session());
    }
    settle_machine(controls);
    releases
}

/// Puts up what one ended session still holds down through the screen input
/// worker's backend.
///
/// The control state is never held across the injection: the lock is taken to
/// take the held input, released for the physical release, and taken again to
/// settle machine ownership.
fn release_session_with(
    input: &dyn ScreenInput,
    controls: &Controls,
    session: &str,
) -> Vec<ControlEvent> {
    let released = match controls.lock() {
        Ok(mut state) => {
            state.end_route(session);
            state.release_input(session)
        }
        Err(_) => return Vec::new(),
    };
    let releases = match released {
        Some((bot, mut held)) => input.release(&bot, &mut held),
        None => Vec::new(),
    };
    // The machine stays claimed through the portal session close: another
    // Space must not be able to claim the machine and open or reuse the same
    // portal session before this channel has closed it. Release ownership
    // after the close completes, including when the close reports an error.
    if local_session_idle(controls) {
        warn_close(input.close_input_session(input.session_epoch()));
    }
    settle_machine(controls);
    releases
}

/// Whether a local channel has no active controller routing input.
fn local_session_idle(controls: &Controls) -> bool {
    controls
        .lock()
        .ok()
        .is_some_and(|state| state.local && state.sessions_empty())
}

/// Settles machine ownership after a release or portal close completed.
fn settle_machine(controls: &Controls) {
    if let Ok(state) = controls.lock() {
        state.refresh_machine();
    }
}

/// Releases the machine claim after a channel-ending close attempt, even when
/// the close failed, so an error can never hold the physical screen forever.
pub(super) fn release_machine_after_close(controls: &Controls) {
    if let Ok(state) = controls.lock() {
        state.release_machine();
    }
}

/// Logs a failed portal close; the session stays retained in its closing state
/// so a later control notice retries the close.
pub(super) fn warn_close(result: Result<(), String>) {
    if let Err(reason) = result {
        tracing::warn!(%reason, "Wayland input session close failed");
    }
}

/// Puts up what one viewer still held when its connection ended.
///
/// Only the session that controlled the screen injected anything, so a
/// watch-only viewer that leaves releases nothing and never disturbs the keys
/// or buttons the controller holds down.
pub(super) fn viewer_departed(
    desktops: &Desktops,
    controls: &Controls,
    session: &str,
) -> Result<Vec<ControlEvent>, String> {
    let injector = controls.lock().ok().and_then(|state| state.inject.clone());
    if let Some(injector) = injector {
        injector.cancel(session);
        injector.release(session.to_owned())?;
        return Ok(Vec::new());
    }
    Ok(release_session(desktops, controls, session))
}

/// Queues one observation frame toward the Space without waiting.
///
/// Used by the screen input worker for a rejected event or a protected
/// refusal; the channel's reader uses the same frame contract for its own
/// observations.
pub(super) fn observe(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    frame: &DeviceFrame,
) -> Result<()> {
    let text = serde_json::to_string(frame)?;
    let size = text.len();
    if within_byte_budget(outbound, OUTBOUND_QUEUE_BYTES, size)
        && answers.try_send((text, size)).is_err()
    {
        release_bytes(outbound, size);
    }
    Ok(())
}

/// Ends every screen and desktop one channel owns.
///
/// Closing first means a start still in flight stops instead of entering the
/// table. Every retained screen task is joined, and one that will not end is
/// aborted and awaited before the last held input is released and the desktops
/// shut down.
pub(super) async fn shutdown_screens(desktops: &Desktops, screens: &Screens, draining: &Draining) {
    desktops.close();
    let served: Vec<ScreenSession> = match screens.lock() {
        Ok(mut screens) => screens.drain().map(|(_, session)| session).collect(),
        Err(_) => Vec::new(),
    };
    for session in &served {
        let _ = session.cancel.send(true);
    }
    let tasks: Vec<tokio::task::JoinHandle<()>> = match draining.lock() {
        Ok(mut draining) => draining.drain(..).collect(),
        Err(_) => Vec::new(),
    };
    for mut task in tasks {
        // Every task is joined, and one that will not end is aborted and
        // awaited: its start guard kills whatever it had begun.
        if tokio::time::timeout(CANCEL_GRACE, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
    }
    desktops.shutdown().await;
}

type PictureSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type PictureBridge = (PictureSocket, Box<dyn ScreenStream + Send>);

/// Serves one Bot's screen until the viewer leaves or the channel ends.
///
/// Returns the reunited picture socket alongside the outcome so the caller can
/// keep the socket alive until its control-channel `ScreenFailed` or
/// `ScreenStopped` frame is queued.
async fn serve_screen(
    config: &Config,
    local: Option<&Controls>,
    capacity: &DesktopCapacity<'_>,
    session: &str,
    bot: &str,
    mut cancelled: watch::Receiver<bool>,
    channel_stop: &mut watch::Receiver<bool>,
) -> (Result<(), String>, Option<PictureSocket>) {
    let setup: Result<Option<PictureBridge>, String> = async {
        let worker = local.is_none();
        let desktop: Box<dyn ScreenStream + Send> = if worker {
            // The lookup, admission, and attach preflight stay under the
            // channel's capacity lock, so a concurrent viewer cannot exceed
            // the desktop limit while a preflight rebuild runs.
            Box::new(capacity.admit_and_watch(bot).await?)
        } else {
            Box::new(
                crate::screen_backend::LocalScreen::from_environment()
                    .watch(bot)
                    .await?,
            )
        };
        // A viewer that left while the desktop was starting needs no connection.
        if *cancelled.borrow() {
            return Ok(None);
        }
        let mut request = screen_url(&config.space_url, session, worker)
            .map_err(|error| format!("{error}"))?
            .into_client_request()
            .map_err(|error| format!("the Space URL is not usable: {error}"))?;
        if worker
            && let Ok(host) = std::env::var("NEHA_WORKER_HOST")
            && !host.trim().is_empty()
        {
            let value = host
                .trim()
                .parse()
                .map_err(|_| "NEHA_WORKER_HOST is not a valid Host header".to_owned())?;
            request
                .headers_mut()
                .insert(tokio_tungstenite::tungstenite::http::header::HOST, value);
        }
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", config.token)
                .parse()
                .map_err(|_| "the saved token is not usable".to_owned())?,
        );
        // The bridge gate is a capability for the local bridge origin only; a
        // request to any other origin never carries it.
        if let Some(cookie) = config.bridge_cookie_for_url(&request.uri().to_string()) {
            request.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::header::COOKIE,
                cookie
                    .parse()
                    .map_err(|_| "the saved bridge cookie is not usable".to_owned())?,
            );
        }
        let config_socket = WebSocketConfig::default()
            .max_message_size(Some(MAX_SCREEN_FRAME_BYTES))
            .max_frame_size(Some(MAX_SCREEN_FRAME_BYTES));
        let connecting = super::channel::connect_websocket(request, Some(config_socket), true);
        let (socket, _) = tokio::select! {
            result = connecting => result.map_err(|error| format!("the Space refused the screen connection: {error}"))?,
            _ = cancelled.changed() => return Ok(None),
            _ = channel_stop.changed() => return Ok(None),
        };
        Ok(Some((socket, desktop)))
    }
    .await;
    let (socket, desktop) = match setup {
        Ok(Some(pair)) => pair,
        Ok(None) => return (Ok(()), None),
        Err(reason) => return (Err(reason), None),
    };
    let _viewer = local.map(LocalViewer::opened);
    let (outcome, socket) =
        bridge_screen(session, socket, desktop, &mut cancelled, channel_stop).await;
    (outcome, Some(socket))
}

trait ScreenStream: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> ScreenStream for T {}

fn screen_finished(session: String, outcome: Result<(), String>) -> DeviceFrame {
    match outcome {
        Ok(()) => DeviceFrame::ScreenStopped { session },
        Err(reason) => DeviceFrame::ScreenFailed { session, reason },
    }
}

/// Copies the picture one way and the viewer's client messages the other.
///
/// The Space relays these bytes untouched; the desktop's VNC server is
/// view-only, so what comes back from a viewer can only ask for more picture.
/// Returns the reunited picture socket so the caller decides when EOF is
/// observed by the Space.
async fn bridge_screen<S: AsyncRead + AsyncWrite + Unpin>(
    session: &str,
    socket: tokio_tungstenite::WebSocketStream<S>,
    desktop: impl ScreenStream,
    cancelled: &mut watch::Receiver<bool>,
    channel_stop: &mut watch::Receiver<bool>,
) -> (Result<(), String>, tokio_tungstenite::WebSocketStream<S>) {
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    let bytes_from_desktop = AtomicU64::new(0);
    let bytes_from_space = AtomicU64::new(0);
    let (mut ws_sink, mut ws_stream) = socket.split();
    let (mut desktop_read, mut desktop_write) = tokio::io::split(desktop);
    let upstream = async {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = tokio::io::AsyncReadExt::read(&mut desktop_read, &mut buffer)
                .await
                .map_err(|e| e.to_string())?;
            if read == 0 {
                return Err("the desktop closed the screen connection unexpectedly".to_owned());
            }
            bytes_from_desktop.fetch_add(read as u64, AtomicOrdering::Relaxed);
            if ws_sink
                .send(Message::Binary(buffer[..read].to_vec().into()))
                .await
                .is_err()
            {
                // The viewer's socket is gone: the bridge ended normally, not
                // because the desktop failed.
                return Ok(());
            }
        }
    };
    let downstream = async {
        while let Some(Ok(message)) = ws_stream.next().await {
            match message {
                Message::Binary(bytes) => {
                    let len = bytes.len();
                    tokio::io::AsyncWriteExt::write_all(&mut desktop_write, &bytes)
                        .await
                        .map_err(|e| e.to_string())?;
                    bytes_from_space.fetch_add(len as u64, AtomicOrdering::Relaxed);
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        Ok(())
    };
    let outcome = tokio::select! {
        biased;
        _ = cancelled.changed() => Ok(()),
        _ = channel_stop.changed() => Ok(()),
        result = upstream => result,
        result = downstream => result,
    };
    if let Err(reason) = &outcome {
        let error_message = neha::diagnostics::scrub_error(reason);
        tracing::warn!(
            target: "neha::computer::screen",
            event = "computer.screen.handshake_failed",
            session = %session,
            bytes_from_desktop = bytes_from_desktop.load(AtomicOrdering::Relaxed),
            bytes_from_space = bytes_from_space.load(AtomicOrdering::Relaxed),
            error_message = error_message.as_str(),
            "the desktop screen connection failed"
        );
    }
    let socket = ws_sink
        .reunite(ws_stream)
        .expect("split halves came from one socket");
    (outcome, socket)
}

/// Returns the WebSocket address one screen session reaches its Space through.
///
/// It follows the control channel's own rule, so a worker presents the public
/// origin exactly as it does for the channel.
fn screen_url(space_url: &str, session: &str, worker: bool) -> Result<String> {
    let socket = if worker {
        socket_url_worker(space_url)?
    } else {
        socket_url(space_url)?
    };
    let base = socket
        .strip_suffix(endpoints::COMPUTER_SOCKET)
        .unwrap_or(&socket)
        .to_owned();
    Ok(format!(
        "{base}{}?session={}",
        endpoints::COMPUTER_SCREEN,
        urlencode(session)
    ))
}

/// Escapes a session name for a query string. Sessions are opaque identifiers,
/// so anything outside the unreserved set is escaped.
fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::{ControlEvent, DesktopSettings, Desktops, HostFrame};

    use super::{
        Admission, DesktopActivity, DesktopCandidate, Draining, IdleCheck, MAX_DESKTOPS,
        MAX_DESKTOPS_REACHED, SCREEN_IDLE_STOP, ScreenSession, Screens, admission,
        begin_idle_check, close_screen, desktop_limit, desktop_may_stop, idle_seconds,
        max_desktops, reset_after_eviction, retain_screen_task, retire_desktop_if_idle,
        screen_idle_stop,
    };

    /// The Space a status-event test's channel serves.
    fn space_config() -> super::Config {
        super::Config {
            space_key: "http://neha-test.localhost".to_owned(),
            space_url: "http://neha-test.localhost:7337".to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
            token: "machine-token".to_owned(),
            workspace: std::env::temp_dir(),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            trust_space_builds: false,
            direct: None,
            bridge: None,
            max_background_processes_pinned: false,
        }
    }

    #[test]
    fn local_activity_records_count_live_viewers_and_input_routes() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::registry().with(
            json_subscriber::fmt::layer()
                .flatten_event(true)
                .with_writer(log.reopen().unwrap()),
        );
        tracing::subscriber::with_default(subscriber, || {
            let controls = Arc::new(Mutex::new(
                super::ControlState::new(true).with_space(&space_config()),
            ));
            let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
            let _first = super::LocalViewer::opened(&controls);
            let second = super::LocalViewer::opened(&controls);
            let _ =
                super::apply_control_mode(&desktops, &controls, "session", "bot", true, true, 1);
            drop(second);
            let _ = super::viewer_departed(&desktops, &controls, "session");
        });
        let records = std::fs::read_to_string(log.path()).unwrap();
        let events: Vec<_> = records
            .lines()
            .map(|line| {
                let record: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(record["target"], "neha::computer::status");
                assert_eq!(record["space_key"], "http://neha-test.localhost");
                assert_eq!(record["space_url"], "http://neha-test.localhost:7337");
                assert_eq!(
                    record["computer_id"],
                    "01890a5d-ac96-774b-bcce-b302099a8057"
                );
                serde_json::json!([record["event"], record["viewers"], record["controlled"]])
            })
            .collect();
        assert_eq!(
            serde_json::json!(events),
            serde_json::json!([
                ["computer.screen.opened", 1, false],
                ["computer.screen.opened", 2, false],
                ["computer.control.changed", 2, true],
                ["computer.screen.closed", 1, true],
                ["computer.control.changed", 1, false],
                ["computer.screen.closed", 0, false]
            ])
        );
    }

    #[tokio::test]
    async fn the_bridge_reports_viewer_close_and_capture_failure_as_distinct_events() {
        use std::{
            io,
            pin::Pin,
            task::{Context, Poll},
        };
        use tokio::io::{AsyncRead, ReadBuf};
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

        struct Locked;
        impl AsyncRead for Locked {
            fn poll_read(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                _: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Poll::Ready(Err(io::Error::other("the screen is locked or unavailable")))
            }
        }
        let (_stop, mut channel_stop) = tokio::sync::watch::channel(false);
        let (close, mut cancelled) = tokio::sync::watch::channel(false);
        let (stream, _viewer) = tokio::io::duplex(128);
        let socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
        let (failure, _socket) = super::bridge_screen(
            "session",
            socket,
            tokio::io::join(Locked, tokio::io::sink()),
            &mut cancelled,
            &mut channel_stop,
        )
        .await;
        assert!(
            matches!(super::screen_finished("session".into(), failure), super::DeviceFrame::ScreenFailed { reason, .. } if reason.contains("locked"))
        );

        let (stream, _viewer) = tokio::io::duplex(128);
        let socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
        let (desktop, _capture) = tokio::io::duplex(128);
        close.send(true).unwrap();
        let (stopped, _socket) = super::bridge_screen(
            "session",
            socket,
            desktop,
            &mut cancelled,
            &mut channel_stop,
        )
        .await;
        assert!(matches!(
            super::screen_finished("session".into(), stopped),
            super::DeviceFrame::ScreenStopped { .. }
        ));
    }

    #[tokio::test]
    async fn the_bridge_logs_a_short_desktop_eof_as_a_handshake_failure() {
        use tokio::io::AsyncWriteExt as _;
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
        use tracing_subscriber::layer::SubscriberExt as _;

        let log = tempfile::NamedTempFile::new().expect("a log file");
        let subscriber = tracing_subscriber::registry().with(
            json_subscriber::fmt::layer()
                .flatten_event(true)
                .with_writer(log.reopen().expect("the log writer")),
        );
        let guard = tracing::subscriber::set_default(subscriber);
        let (_stop, mut channel_stop) = tokio::sync::watch::channel(false);
        let (_close, mut cancelled) = tokio::sync::watch::channel(false);
        let (desktop, mut writer) = tokio::io::duplex(256);
        writer
            .write_all(b"RFB 003.003\n\x00\x00\x00\x00\x00\x00\x00\x1aToo many security failures")
            .await
            .expect("the rejection frame is written");
        drop(writer);
        let (stream, _viewer) = tokio::io::duplex(256);
        let socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
        let (failure, _socket) = super::bridge_screen(
            "session-1",
            socket,
            desktop,
            &mut cancelled,
            &mut channel_stop,
        )
        .await;
        assert!(failure.is_err(), "an unexpected desktop EOF is a failure");
        assert!(matches!(
            super::screen_finished("session-1".into(), failure),
            super::DeviceFrame::ScreenFailed { .. }
        ));
        drop(guard);
        let records: Vec<serde_json::Value> = std::fs::read_to_string(log.path())
            .expect("the log")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON log line"))
            .collect();
        let failed: Vec<&serde_json::Value> = records
            .iter()
            .filter(|record| record["event"] == "computer.screen.handshake_failed")
            .collect();
        assert_eq!(failed.len(), 1, "{records:?}");
        let event = failed[0];
        assert_eq!(event["level"], "WARN");
        assert_eq!(event["target"], "neha::computer::screen");
        assert_eq!(event["session"], "session-1");
        assert_eq!(event["bytes_from_desktop"], 46);
        assert_eq!(event["bytes_from_space"], 0);
        assert!(
            event["error_message"]
                .as_str()
                .is_some_and(|message| message.contains("desktop closed")),
            "{event:?}"
        );
        assert!(
            !records
                .iter()
                .any(|record| record.to_string().contains("Too many security")),
            "picture bytes never enter the log: {records:?}"
        );
    }

    #[test]
    fn closing_a_viewer_signals_it_and_keeps_its_entry_until_it_records_the_departure() {
        let screens: Screens = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        screens.lock().unwrap().insert(
            "viewer".to_owned(),
            ScreenSession {
                bot: "bot".to_owned(),
                cancel,
            },
        );
        close_screen(&screens, "viewer");
        assert!(*cancelled.borrow(), "the viewer is told to end");
        // The serving task records the departure as the desktop's last
        // activity and only then removes its entry, so an idle check that is
        // already waiting cannot see zero viewers beside an old timestamp.
        assert!(
            screens.lock().unwrap().contains_key("viewer"),
            "the entry outlives the signal"
        );
    }

    #[test]
    fn a_desktop_stops_only_when_idle_and_unwatched() {
        let now = std::time::Instant::now();
        let idle = screen_idle_stop();
        let activity = |last, in_flight| DesktopActivity {
            last,
            in_flight,
            reaping: false,
            generation: 0,
        };
        assert!(
            desktop_may_stop(None, false, false, now),
            "a desktop with no activity entry is idle"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now), 0)), true, false, now),
            "a viewer keeps the desktop up"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now - idle), 0)), false, true, now),
            "a screen a User holds stays up through the reconnect grace"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now), 1)), false, false, now),
            "a screen action in flight keeps the desktop up"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now), 0)), false, false, now),
            "recent activity keeps the desktop up"
        );
        assert!(
            desktop_may_stop(Some(&activity(Some(now - idle), 0)), false, false, now),
            "no viewer, no in-flight action, and a full idle interval stops it"
        );
        assert!(
            !desktop_may_stop(
                Some(&activity(Some(now - idle + Duration::from_millis(1)), 0)),
                false,
                false,
                now
            ),
            "one instant under the interval keeps the desktop up"
        );
    }

    #[test]
    fn the_screen_limits_parse_with_stable_defaults() {
        assert_eq!(SCREEN_IDLE_STOP, Duration::from_secs(300));
        assert_eq!(MAX_DESKTOPS, 2);
        assert_eq!(idle_seconds("5"), Some(Duration::from_secs(5)));
        assert_eq!(
            idle_seconds("0"),
            None,
            "zero would spin the idle check while a screen stays busy"
        );
        assert_eq!(idle_seconds("soon"), None);
        assert_eq!(desktop_limit("3"), Some(3));
        assert_eq!(desktop_limit("0"), None);
        assert_eq!(desktop_limit("many"), None);
        // The process reads its override once; without one, the default is
        // what every idle check and admission sees.
        match std::env::var("NEHA_SCREEN_IDLE_SECONDS") {
            Ok(value) => assert_eq!(
                screen_idle_stop(),
                idle_seconds(&value).unwrap_or(SCREEN_IDLE_STOP)
            ),
            Err(_) => assert_eq!(screen_idle_stop(), SCREEN_IDLE_STOP),
        }
        match std::env::var("NEHA_SCREEN_MAX_SCREENS") {
            Ok(value) => assert_eq!(
                max_desktops(),
                desktop_limit(&value).unwrap_or(MAX_DESKTOPS)
            ),
            Err(_) => assert_eq!(max_desktops(), MAX_DESKTOPS),
        }
    }

    /// Builds a running desktop's eviction view for the table below.
    fn candidate(
        bot: &str,
        seconds_ago: Option<u64>,
        watched: bool,
        held: bool,
        in_flight: usize,
    ) -> DesktopCandidate {
        DesktopCandidate {
            bot: bot.to_owned(),
            last_active: seconds_ago
                .map(|seconds| std::time::Instant::now() - Duration::from_secs(seconds)),
            watched,
            held,
            in_flight,
        }
    }

    #[test]
    fn a_new_desktop_evicts_the_least_recent_idle_one_and_refuses_when_all_are_busy() {
        use Admission::{Evict, Refuse, Start};

        let cases = [
            // Below the limit nothing is stopped, even with running desktops.
            (
                1,
                2,
                vec![candidate("bot-a", Some(5), false, false, 0)],
                Start,
            ),
            // At the limit the least recently active idle desktop gives way.
            (
                2,
                2,
                vec![
                    candidate("bot-b", Some(1), false, false, 0),
                    candidate("bot-a", Some(5), false, false, 0),
                ],
                Evict("bot-a".to_owned()),
            ),
            // A watched desktop is never stopped, even when it is the oldest.
            (
                2,
                2,
                vec![candidate("bot-a", Some(9), true, false, 0)],
                Refuse,
            ),
            // A held screen (including its reconnect grace) is never stopped.
            (
                2,
                2,
                vec![candidate("bot-a", Some(9), false, true, 0)],
                Refuse,
            ),
            // A screen action in flight is never stopped.
            (
                2,
                2,
                vec![candidate("bot-a", Some(9), false, false, 1)],
                Refuse,
            ),
            // The requested desktop is not its own victim.
            (
                2,
                2,
                vec![candidate("wanted", Some(9), false, false, 0)],
                Refuse,
            ),
            // A desktop with no recorded activity is the oldest of all.
            (
                2,
                2,
                vec![
                    candidate("bot-a", None, false, false, 0),
                    candidate("bot-b", Some(1), false, false, 0),
                ],
                Evict("bot-a".to_owned()),
            ),
        ];
        for (running, limit, candidates, expected) in cases {
            assert_eq!(
                admission(running, limit, "wanted", &candidates),
                expected,
                "running={running} limit={limit}"
            );
        }
        // The refusal text is what the Space and the Bot see, so it stays put.
        assert_eq!(
            MAX_DESKTOPS_REACHED,
            "this Computer is holding as many screens as it can; retry once another screen is idle"
        );
    }

    #[tokio::test]
    async fn an_acquisition_waits_for_the_retirement_of_the_desktop_it_raced() {
        let state = Arc::new(tokio::sync::Mutex::new(DesktopActivity {
            last: Some(std::time::Instant::now() - screen_idle_stop()),
            in_flight: 0,
            reaping: true,
            generation: 1,
        }));
        // The idle check holds the state lock from its decision through the
        // stop; the stop is a gate the test releases, never a sleep.
        let gate = Arc::new(tokio::sync::Notify::new());
        let (retiring, retired) = tokio::sync::oneshot::channel();
        let reaper = tokio::spawn({
            let state = Arc::clone(&state);
            let gate = Arc::clone(&gate);
            async move {
                let stop = async move {
                    let _ = retiring.send(());
                    gate.notified().await;
                };
                retire_desktop_if_idle(&state, 1, false, false, stop).await
            }
        });
        retired
            .await
            .expect("the decision is made and the stop begun");

        // A viewer arrives while the desktop retires: it must wait for the
        // stop before it touches the state, instead of acquiring the desktop
        // that is about to go away.
        let touched = Arc::new(AtomicBool::new(false));
        let viewer = tokio::spawn({
            let state = Arc::clone(&state);
            let touched = Arc::clone(&touched);
            async move {
                let mut activity = state.lock().await;
                activity.last = Some(std::time::Instant::now());
                touched.store(true, Ordering::SeqCst);
            }
        });
        tokio::task::yield_now().await;
        assert!(
            !touched.load(Ordering::SeqCst),
            "a viewer cannot acquire a desktop that is being retired"
        );

        gate.notify_one();
        assert_eq!(
            reaper.await.unwrap(),
            IdleCheck::Retired,
            "the idle desktop is retired"
        );
        viewer.await.unwrap();
        assert!(
            touched.load(Ordering::SeqCst),
            "the viewer acquires the desktop once the retirement is over"
        );
        let activity = state.lock().await;
        assert!(
            !desktop_may_stop(Some(&activity), false, false, std::time::Instant::now()),
            "the fresh desktop starts its own idle interval"
        );
    }

    #[test]
    fn one_idle_check_owns_the_epoch_at_a_time_and_an_eviction_starts_the_next() {
        let mut activity = DesktopActivity {
            last: None,
            in_flight: 0,
            reaping: false,
            generation: 7,
        };
        assert_eq!(begin_idle_check(&mut activity), Some(8));
        assert!(
            activity.reaping,
            "the check owns the desktop while it waits"
        );
        assert_eq!(
            begin_idle_check(&mut activity),
            None,
            "a second scheduler joins the check that waits"
        );
        reset_after_eviction(&mut activity);
        assert_eq!(activity.generation, 9, "the eviction retires the old check");
        assert!(!activity.reaping, "the next desktop starts its own check");
        assert_eq!(begin_idle_check(&mut activity), Some(10));
    }

    #[tokio::test]
    async fn an_idle_check_from_a_replaced_epoch_never_stops_the_new_desktop() {
        let now = std::time::Instant::now();
        // An idle check captured epoch 1, and while it slept the capacity
        // policy evicted that desktop and another action acquired the
        // replacement.
        let mut activity = DesktopActivity {
            last: Some(now - screen_idle_stop()),
            in_flight: 0,
            reaping: true,
            generation: 1,
        };
        reset_after_eviction(&mut activity);
        activity.last = Some(now);
        activity.in_flight = 1;
        let state = Arc::new(tokio::sync::Mutex::new(activity));
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = {
            let stopped = Arc::clone(&stopped);
            async move {
                stopped.store(true, Ordering::SeqCst);
            }
        };
        let decision = retire_desktop_if_idle(&state, 1, false, false, stop).await;
        assert_eq!(decision, IdleCheck::Stale, "the old epoch was replaced");
        assert!(
            !stopped.load(Ordering::SeqCst),
            "an old timer never stops the desktop that replaced its own"
        );

        // The same check against the current epoch still retires an idle
        // desktop, so the guard does not disable retirement altogether.
        let state = Arc::new(tokio::sync::Mutex::new(DesktopActivity {
            last: Some(now - screen_idle_stop()),
            in_flight: 0,
            reaping: true,
            generation: 2,
        }));
        let decision = retire_desktop_if_idle(&state, 2, false, false, async {}).await;
        assert_eq!(decision, IdleCheck::Retired);
    }

    #[tokio::test]
    async fn a_channel_keeps_no_handle_for_a_screen_task_that_ended() {
        let draining: Draining = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..5 {
            retain_screen_task(&draining, tokio::spawn(async {}));
        }
        // Let the finished viewer tasks report themselves, then count what one
        // more viewer's arrival keeps.
        while draining
            .lock()
            .unwrap()
            .iter()
            .any(|task| !task.is_finished())
        {
            tokio::task::yield_now().await;
        }
        let running = tokio::spawn(std::future::pending::<()>());
        retain_screen_task(&draining, running);
        assert_eq!(
            draining.lock().unwrap().len(),
            1,
            "the finished screen tasks are joined and forgotten, only the running one stays"
        );

        let tasks: Vec<_> = draining.lock().unwrap().drain(..).collect();
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
    }

    #[test]
    fn control_state_routes_input_only_for_the_controlled_session() {
        let mut controls = super::ControlState::default();
        let _ = controls.set("session-1", "bot-1", true, true, 0);
        assert!(controls.routes("session-1", "bot-1"));
        assert!(!controls.routes("session-2", "bot-1"));
        assert!(!controls.routes("session-1", "bot-2"));
        assert!(controls.is_held("bot-1"));
        assert!(!controls.is_held("bot-2"));

        // A newer session that took the Bot over is not cleared by a stale
        // release from the session it replaced, and that stale release owes
        // the screen no release of its own.
        assert_eq!(
            controls.set("session-2", "bot-1", true, true, 0),
            Some("session-1".to_owned()),
            "a newer session ends the control the older one had"
        );
        assert_eq!(
            controls.set("session-1", "bot-1", false, false, 0),
            None,
            "a stale release ends nothing"
        );
        assert!(controls.routes("session-2", "bot-1"));
        assert!(controls.is_held("bot-1"));

        let _ = controls.set("session-2", "bot-1", false, false, 0);
        assert!(!controls.is_held("bot-1"));
        assert!(!controls.routes("session-2", "bot-1"));
    }

    #[test]
    fn a_held_screen_lease_outlives_its_viewer_and_ends_on_release() {
        let mut controls = super::ControlState::default();
        let _ = controls.set("session-1", "bot-1", true, true, 0);
        assert!(controls.is_held("bot-1"));

        // The viewer left inside the grace: input routes nowhere, but the
        // screen still belongs to its User, so the desktop must stay up and
        // the Bot's screen actions stay paused.
        let _ = controls.set("session-1", "bot-1", false, true, 0);
        assert!(!controls.routes("session-1", "bot-1"));
        assert!(
            controls.is_held("bot-1"),
            "the grace keeps the screen held for its User"
        );

        // The release or the end of the grace gives the screen back.
        let _ = controls.set("session-1", "bot-1", false, false, 0);
        assert!(!controls.is_held("bot-1"));

        // A frame written before the lease field carried no truth about it:
        // it decodes as a plain release, so a screen nobody holds is free.
        let old = serde_json::from_value::<HostFrame>(serde_json::json!({
            "type": "control_mode",
            "session": "session-1",
            "bot": "bot-1",
            "controlled": false,
        }))
        .unwrap();
        assert_eq!(
            old,
            HostFrame::ControlMode {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: false,
                held: false,
                generation: 0,
            }
        );
    }

    #[test]
    fn a_control_notice_states_the_generation_screen_input_is_judged_against() {
        let controls = super::Controls::default();
        assert_eq!(
            controls.lock().unwrap().generation("bot-1"),
            None,
            "a Bot the Space never stated a generation for is unknown"
        );
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        let _ =
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", true, true, 1);
        assert_eq!(controls.lock().unwrap().generation("bot-1"), Some(1));
        let _ =
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", false, false, 3);
        assert_eq!(
            controls.lock().unwrap().generation("bot-1"),
            Some(3),
            "a release states the generation after the handoff it recorded"
        );
    }

    #[test]
    fn a_screen_input_is_stale_only_against_a_generation_the_worker_heard() {
        let controls = super::Controls::default();
        assert!(
            !super::screen_input_is_stale(&controls, "bot-1", Some(3)),
            "a generation the worker never heard cannot judge the action"
        );
        let _ = super::apply_control_mode(
            &Desktops::new(std::env::temp_dir(), DesktopSettings::default()),
            &controls,
            "session-1",
            "bot-1",
            true,
            true,
            3,
        );
        assert!(
            !super::screen_input_is_stale(&controls, "bot-1", Some(3)),
            "the generation the screen holds lets the action run"
        );
        assert!(
            super::screen_input_is_stale(&controls, "bot-1", Some(2)),
            "an older generation is a screen that changed hands"
        );
        assert!(
            !super::screen_input_is_stale(&controls, "bot-1", None),
            "an action that names no generation is not judged"
        );
    }

    #[test]
    fn ending_control_releases_the_keys_and_buttons_the_screen_holds() {
        // A viewer holds Shift and the left button down while it controls the
        // screen. The Space then releases the screen, and the interrupted
        // viewer never sent the releases the desktop is owed.
        let controls = super::Controls::default();
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        assert!(
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", true, true, 0)
                .expect("taking control applies")
                .is_empty(),
            "taking control owes no release"
        );
        {
            let mut state = controls.lock().unwrap();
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
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
            ] {
                state.record_input("session-1", "bot-1", event);
            }
        }
        // The desktop never started in this test, so the releases are only
        // returned; a running desktop receives the same events.
        assert_eq!(
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", false, true, 0)
                .expect("the release applies"),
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
            "the held Shift and button go up, and the letter already up is not released again"
        );
        assert!(
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", false, true, 0)
                .expect("a second release applies")
                .is_empty(),
            "one release is owed and sent once"
        );
        // The lease the grace keeps is not control: the screen stays held for
        // its User while nothing is still down on it.
        assert!(controls.lock().unwrap().is_held("bot-1"));
    }

    #[test]
    fn a_watcher_that_leaves_releases_nothing_the_controller_holds() {
        // One session controls the Bot's screen and holds Shift down. A
        // watch-only session of the same screen closes; its departure must
        // not put up the controller's key or button.
        let controls = super::Controls::default();
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        let _ =
            super::apply_control_mode(&desktops, &controls, "controller", "bot-1", true, true, 0);
        controls.lock().unwrap().record_input(
            "controller",
            "bot-1",
            ControlEvent::Key {
                keysym: 0xffe1,
                pressed: true,
            },
        );
        assert!(
            super::viewer_departed(&desktops, &controls, "watcher")
                .expect("the watcher departure applies")
                .is_empty(),
            "a watcher never injected input, so its departure owes no release"
        );
        assert_eq!(
            super::viewer_departed(&desktops, &controls, "controller")
                .expect("the controller departure applies"),
            [ControlEvent::Key {
                keysym: 0xffe1,
                pressed: false,
            }],
            "the controller's own held key comes up when it goes"
        );
    }

    #[test]
    fn a_new_controller_releases_only_the_session_it_replaced() {
        let controls = super::Controls::default();
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        let _ =
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", true, true, 0);
        controls.lock().unwrap().record_input(
            "session-1",
            "bot-1",
            ControlEvent::Button {
                button: 1,
                pressed: true,
            },
        );
        // A newer session takes the screen: only the session it replaced owes
        // its held input, and the new session starts with nothing down.
        assert_eq!(
            super::apply_control_mode(&desktops, &controls, "session-2", "bot-1", true, true, 0)
                .expect("the takeover applies"),
            [ControlEvent::Button {
                button: 1,
                pressed: false,
            }]
        );
        assert!(
            super::viewer_departed(&desktops, &controls, "session-1")
                .expect("the replaced session departure applies")
                .is_empty(),
            "the replaced session already released its input"
        );
        controls.lock().unwrap().record_input(
            "session-2",
            "bot-1",
            ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            },
        );
        assert_eq!(
            super::viewer_departed(&desktops, &controls, "session-2")
                .expect("the new session departure applies"),
            [ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }],
            "the new session's own held key comes up"
        );
    }

    #[test]
    fn every_screen_a_channel_ends_puts_up_what_it_holds() {
        #[derive(Default)]
        struct RecordingInput {
            released: Mutex<Vec<Vec<ControlEvent>>>,
            close_calls: std::sync::atomic::AtomicUsize,
        }
        impl super::ScreenInput for RecordingInput {
            fn inject(
                &self,
                _bot: &str,
                _event: &ControlEvent,
                _cancel: &crate::screen_backend::InjectCancel,
            ) -> Result<crate::screen_backend::InjectOutcome, crate::screen_backend::InjectError>
            {
                Ok(crate::screen_backend::InjectOutcome::Applied)
            }
            fn release(&self, _bot: &str, held: &mut crate::HeldInput) -> Vec<ControlEvent> {
                self.released.lock().unwrap().push(held.releases());
                Vec::new()
            }
            fn close_input_session(&self, _: Option<u64>) -> Result<(), String> {
                self.close_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
        let controls = super::Controls::default();
        {
            let mut state = controls.lock().unwrap();
            let _ = state.set("session-1", "bot-1", true, true, 0);
            let _ = state.set("session-2", "bot-2", true, true, 0);
            state.record_input(
                "session-1",
                "bot-1",
                ControlEvent::Key {
                    keysym: 0xffe1,
                    pressed: true,
                },
            );
            state.record_input(
                "session-2",
                "bot-2",
                ControlEvent::Button {
                    button: 3,
                    pressed: true,
                },
            );
        }
        let input = RecordingInput::default();
        super::inject::release_all_with(&input, &controls);
        let released = input.released.lock().unwrap();
        assert_eq!(released.len(), 2, "both sessions' held input went up");
        assert!(
            released
                .iter()
                .any(|events| events.contains(&ControlEvent::Key {
                    keysym: 0xffe1,
                    pressed: false,
                }))
        );
        assert!(
            released
                .iter()
                .any(|events| events.contains(&ControlEvent::Button {
                    button: 3,
                    pressed: false,
                }))
        );
        let mut state = controls.lock().unwrap();
        assert!(
            state.release_input("session-1").is_none(),
            "session-1 owes no release"
        );
        assert!(
            state.release_input("session-2").is_none(),
            "session-2 owes no release"
        );
    }

    #[tokio::test]
    async fn dropping_a_screen_action_guard_releases_activity_and_schedules_idle_stop() {
        let activities: super::Activities = Default::default();
        let desktops = Arc::new(Desktops::new(
            std::env::temp_dir(),
            DesktopSettings::default(),
        ));
        let screens: super::Screens = Default::default();
        let controls: super::Controls = Default::default();
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

        let state = super::begin_screen_action(&activities, "bot-1").await;
        let guard = super::ScreenActionGuard {
            state: Some(Arc::clone(&state)),
            idle_stop: Some(super::IdleStop {
                activities: Arc::clone(&activities),
                desktops: Arc::clone(&desktops),
                screens: Arc::clone(&screens),
                controls: Arc::clone(&controls),
                bot: "bot-1".to_owned(),
                stop: stop_rx,
            }),
        };
        assert_eq!(state.lock().await.in_flight, 1);

        // Dropping mid-flight simulates Cancel during `screen_action().await`.
        drop(guard);
        assert_eq!(
            state.lock().await.in_flight,
            0,
            "uncontended drop decrements in_flight immediately"
        );
        // Let the spawned idle-stop scheduler mark `reaping = true`.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !state.lock().await.reaping {
            assert!(
                tokio::time::Instant::now() < deadline,
                "dropping a cancelled screen action must still schedule idle stop"
            );
            tokio::task::yield_now().await;
        }
        let _ = stop_tx.send(true);
    }

    #[tokio::test]
    async fn cancelling_finish_while_state_lock_is_contended_still_releases_activity() {
        let activities: super::Activities = Default::default();
        let state = super::begin_screen_action(&activities, "bot-1").await;
        let guard = super::ScreenActionGuard {
            state: Some(Arc::clone(&state)),
            idle_stop: None,
        };

        // Hold the state lock so `guard.finish()` suspends at `state.lock().await`.
        let held = state.lock().await;
        let finish = tokio::spawn(async move {
            guard.finish().await;
        });
        tokio::task::yield_now().await;
        finish.abort();
        let _ = finish.await;
        drop(held);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while state.lock().await.in_flight != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "aborting finish() while contended must not leak in_flight"
            );
            tokio::task::yield_now().await;
        }
    }

    /// One local channel sharing a machine-level control gate.
    fn gated_controls(space_key: &str, machine: &super::MachineControls) -> super::Controls {
        Arc::new(Mutex::new(
            super::ControlState::new(true)
                .with_space(&super::Config {
                    space_key: space_key.to_owned(),
                    space_url: space_key.to_owned(),
                    computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
                    token: "machine-token".to_owned(),
                    workspace: std::env::temp_dir(),
                    max_background_processes:
                        neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
                    trust_space_builds: false,
                    direct: None,
                    bridge: None,
                    max_background_processes_pinned: false,
                })
                .with_machine(Some(machine.clone())),
        ))
    }

    #[test]
    fn a_second_space_control_is_refused_while_the_machine_is_owned() {
        let machine: super::MachineControls = Default::default();
        let first = gated_controls("https://a.example.com", &machine);
        let second = gated_controls("https://b.example.com", &machine);
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", true, true, 1);

        // The second Space's authority named a controller, but it must not
        // enter the sessions or inject anything while A owns the machine.
        assert_eq!(
            second
                .lock()
                .unwrap()
                .set("session-b", "bot-b", true, true, 1),
            None
        );
        {
            let state = second.lock().unwrap();
            assert!(!state.routes("session-b", "bot-b"));
            assert!(!state.may_inject());
            assert!(state.is_held("bot-b"), "the other Space holds the machine");
        }
        assert!(first.lock().unwrap().may_inject());

        // A's release makes the machine free, but B asks again; it is not
        // promoted silently by A's release.
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", false, false, 1);
        assert!(!second.lock().unwrap().may_inject());
        assert!(!second.lock().unwrap().routes("session-b", "bot-b"));

        second
            .lock()
            .unwrap()
            .set("session-b", "bot-b", true, true, 1);
        assert!(second.lock().unwrap().routes("session-b", "bot-b"));
        assert!(second.lock().unwrap().may_inject());
    }

    #[test]
    fn the_machine_is_kept_through_the_reconnect_grace() {
        let machine: super::MachineControls = Default::default();
        let first = gated_controls("https://a.example.com", &machine);
        let second = gated_controls("https://b.example.com", &machine);
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", true, true, 1);

        // The viewer left, but the screen is leased for the reconnect grace:
        // A keeps the machine and B is still refused.
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", false, true, 2);
        assert!(first.lock().unwrap().is_held("bot-a"));
        assert!(!first.lock().unwrap().machine_held_by_other());
        assert_eq!(
            second
                .lock()
                .unwrap()
                .set("session-b", "bot-b", true, true, 2),
            None
        );
        assert!(second.lock().unwrap().is_held("bot-b"));

        // The grace ends: the lease goes, ownership is released, and B's next
        // request can take the machine.
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", false, false, 3);
        assert!(!first.lock().unwrap().is_held("bot-a"));
        assert!(!second.lock().unwrap().is_held("bot-b"));
        second
            .lock()
            .unwrap()
            .set("session-b", "bot-b", true, true, 3);
        assert!(second.lock().unwrap().routes("session-b", "bot-b"));
        assert!(second.lock().unwrap().may_inject());
    }

    #[test]
    fn a_release_puts_the_holders_keys_up_before_the_machine_goes() {
        let machine: super::MachineControls = Default::default();
        let first = gated_controls("https://a.example.com", &machine);
        let second = gated_controls("https://b.example.com", &machine);
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", true, true, 1);
        first.lock().unwrap().record_input(
            "session-a",
            "bot-a",
            ControlEvent::Key {
                keysym: 0xffe1,
                pressed: true,
            },
        );

        // Releasing the held key is still done by the owner; ownership only
        // goes after the key is up.
        let mut first_state = first.lock().unwrap();
        assert!(first_state.may_inject());
        assert!(first_state.release_input("session-a").is_some());
        assert!(
            first_state.may_inject(),
            "keys are released while still owner"
        );
        first_state.release_machine();
        drop(first_state);

        second
            .lock()
            .unwrap()
            .set("session-b", "bot-b", true, true, 1);
        assert!(second.lock().unwrap().may_inject());
    }

    #[test]
    fn another_pairing_keeps_only_its_own_held_keys() {
        let machine: super::MachineControls = Default::default();
        let first = gated_controls("https://a.example.com", &machine);
        let second = gated_controls("https://b.example.com", &machine);
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", true, true, 1);
        {
            let mut state = second.lock().unwrap();
            // The refused Space injected nothing; a key it recorded itself
            // stays its own even when the owner releases its session.
            state.record_input(
                "session-b",
                "bot-b",
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
            );
            assert!(state.release_input("session-a").is_none());
        }
        first
            .lock()
            .unwrap()
            .set("session-a", "bot-a", false, false, 1);
        let mut state = second.lock().unwrap();
        let (bot, mut held) = state
            .release_input("session-b")
            .expect("the waiting Space keeps its own held input");
        assert_eq!(bot, "bot-b");
        assert!(!held.releases().is_empty());
    }

    #[tokio::test]
    async fn local_actions_serialize_across_space_channels() {
        let machine: super::MachineControls = Default::default();
        let first = gated_controls("https://a.example.com", &machine);
        let second = gated_controls("https://b.example.com", &machine);
        let held = super::ControlState::order_local_action(&first)
            .await
            .expect("a local channel has an action lock");
        let waiting = tokio::spawn({
            let second = Arc::clone(&second);
            async move {
                super::ControlState::order_local_action(&second)
                    .await
                    .is_some()
            }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "A's action must finish first");
        drop(held);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
                .await
                .expect("the second action starts after the first")
                .expect("the second action task finishes")
        );
    }

    #[test]
    fn two_run_processes_cannot_own_one_machine() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let mut first = super::MachineControl::with_lock_file(path.clone());
        let mut second = super::MachineControl::with_lock_file(path.clone());

        assert!(first.claim("https://a.example.com"));
        assert!(!second.claim("https://b.example.com"));
        assert!(second.owned_by_other("https://b.example.com"));

        // The file lock itself is what excludes the other process; after the
        // first owner releases, the second can take it.
        first.release("https://a.example.com");
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        probe.try_lock().expect("the released file lock is free");
        let _ = probe.unlock();
        assert!(second.claim("https://b.example.com"));
    }

    #[test]
    fn a_reconnected_claim_of_the_same_space_replaces_the_old_claim_only_forward() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let mut gate = super::MachineControl::with_lock_file(path.clone());
        assert!(gate.claim_for("https://a.example.com", 1));
        assert!(gate.claim_for("https://a.example.com", 2));
        assert!(gate.owns("https://a.example.com"));
        assert!(gate.owns_claim("https://a.example.com", 2));
        assert!(!gate.owns_claim("https://a.example.com", 1));

        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        assert!(
            probe.try_lock().is_err(),
            "the newer claim keeps the old claim's lock file"
        );
        let _ = probe.unlock();

        // The detached older state's release and an even older claim cannot
        // touch the newer claim.
        gate.release_claim("https://a.example.com", 1);
        assert!(gate.owns_claim("https://a.example.com", 2));
        assert!(!gate.claim_for("https://a.example.com", 1));
        assert!(gate.owns_claim("https://a.example.com", 2));
        assert!(!gate.claim_for("https://b.example.com", 3));

        gate.release_claim("https://a.example.com", 2);
        assert!(!gate.owns("https://a.example.com"));
        probe.try_lock().expect("release frees the machine lock");
    }

    /// A local channel whose machine gate uses one lock file.
    fn locked_controls(lock_path: &std::path::Path) -> (super::MachineControls, super::Controls) {
        let machine: super::MachineControls = Arc::new(Mutex::new(
            super::MachineControl::with_lock_file(lock_path.to_path_buf()),
        ));
        let controls = gated_controls("https://a.example.com", &machine);
        (machine, controls)
    }

    #[test]
    fn a_physical_action_is_refused_while_another_process_holds_the_lock() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let (machine, _controls) = locked_controls(&path);
        let external = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        external.try_lock().unwrap();

        assert!(machine.lock().unwrap().begin_physical_action().is_err());
        external.unlock().unwrap();
        assert!(machine.lock().unwrap().begin_physical_action().is_ok());
    }

    #[test]
    fn an_action_holds_the_machine_lock_until_it_ends() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let (machine, _controls) = locked_controls(&path);
        let guard = machine.lock().unwrap().begin_physical_action().unwrap();
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        assert!(probe.try_lock().is_err(), "the action holds the lock");
        drop(guard);
        probe.try_lock().expect("the lock is free after the action");
    }

    #[test]
    fn a_cancelled_action_releases_the_machine_lock() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let (machine, _controls) = locked_controls(&path);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = machine.lock().unwrap().begin_physical_action().unwrap();
            panic!("cancelled while acting");
        }))
        .unwrap_err();
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        probe
            .try_lock()
            .expect("dropping the guard during unwinding releases the lock");
    }

    #[test]
    fn an_owner_takes_actions_under_its_held_lock() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let (machine, _controls) = locked_controls(&path);
        assert!(machine.lock().unwrap().claim("https://a.example.com"));
        // The gate already holds the file, so the action reuses it instead of
        // trying to lock a second descriptor it would deadlock on.
        let guard = machine.lock().unwrap().begin_physical_action().unwrap();
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        assert!(probe.try_lock().is_err(), "ownership holds the lock");
        drop(guard);
        machine.lock().unwrap().release("https://a.example.com");
        probe.try_lock().expect("release frees the machine lock");
    }

    #[tokio::test]
    async fn a_bot_screen_action_is_refused_while_another_process_holds_the_lock() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let (_machine, controls) = locked_controls(&path);
        let external = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        external.try_lock().unwrap();

        let config = super::Config {
            space_key: "https://a.example.com".to_owned(),
            space_url: "https://a.example.com".to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
            token: "machine-token".to_owned(),
            workspace: directory.path().to_path_buf(),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            trust_space_builds: false,
            direct: None,
            bridge: None,
            max_background_processes_pinned: false,
        };
        let desktops = Arc::new(Desktops::new(directory.path(), DesktopSettings::default()));
        let runtimes: crate::resident::Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let current = Mutex::new(None);
        let local_apps = crate::screen_backend::LocalApps::default();
        let screens = Arc::new(Mutex::new(HashMap::new()));
        let activities = Arc::new(Mutex::new(HashMap::new()));
        let desktop_starts = Arc::new(tokio::sync::Mutex::new(()));
        let draining = Arc::new(Mutex::new(Vec::new()));
        let active_workspace = Arc::new(std::sync::RwLock::new(directory.path().to_path_buf()));
        let workspace_history = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let context = super::FrameContext {
            config: &config,
            hidden: &[],
            denied: &[],
            runtimes: &runtimes,
            active_workspace: &active_workspace,
            workspace_history: &workspace_history,
            current: &current,
            desktops: &desktops,
            local_apps: &local_apps,
            screens: &screens,
            controls: &controls,
            activities: &activities,
            desktop_starts: &desktop_starts,
            draining: &draining,
            stop: None,
            worker: false,
        };
        let frame = super::execute_screen_action(
            context,
            1,
            "bot-1",
            "bot-1",
            &crate::screen_driver::ScreenCommand::Screenshot,
            None,
        )
        .await;
        match frame {
            crate::DeviceFrame::Result { status, output, .. } => {
                assert_eq!(status, crate::ActionStatus::Failed);
                assert!(
                    output.text.contains("using the screen")
                        || output.text.contains("busy in another Computer process"),
                    "a local refusal, not an action: {}",
                    output.text
                );
            }
            other => panic!("a busy machine must fail the action, got {other:?}"),
        }

        // The refused action never held the lock; the external owner is free
        // to release it afterwards.
        external.unlock().unwrap();
    }

    #[tokio::test]
    async fn bridge_screen_keeps_picture_socket_alive_until_dropped() {
        use futures_util::StreamExt as _;
        use tokio::io::AsyncWriteExt as _;
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

        let (_stop, mut channel_stop) = tokio::sync::watch::channel(false);
        let (_close, mut cancelled) = tokio::sync::watch::channel(false);
        let (client_io, server_io) = tokio::io::duplex(256);
        let client_ws = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let mut server_ws = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
        let (desktop, mut writer) = tokio::io::duplex(256);
        writer.write_all(b"RFB 003.008\n").await.unwrap();
        drop(writer);

        let (outcome, picture_socket) = super::bridge_screen(
            "session-keep-alive",
            client_ws,
            desktop,
            &mut cancelled,
            &mut channel_stop,
        )
        .await;
        assert!(outcome.is_err(), "unexpected desktop EOF reports failure");

        let first = tokio::time::timeout(Duration::from_secs(2), server_ws.next())
            .await
            .expect("initial bytes arrive")
            .expect("stream stays open")
            .expect("valid binary frame");
        assert_eq!(
            first,
            tokio_tungstenite::tungstenite::Message::Binary(b"RFB 003.008\n".to_vec().into())
        );

        assert!(
            tokio::time::timeout(Duration::from_millis(50), server_ws.next())
                .await
                .is_err(),
            "the peer must not observe EOF while the caller still holds the picture socket"
        );

        drop(picture_socket);
        let eof = tokio::time::timeout(Duration::from_secs(2), server_ws.next())
            .await
            .expect("dropping the picture socket delivers EOF");
        assert!(
            matches!(
                eof,
                None | Some(Err(_)) | Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))
            ),
            "expected EOF after drop, got {eof:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_admit_cannot_exceed_max_desktops_during_attach_preflight_rebuild() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("a temporary root");
        let limit = max_desktops();
        let reserved = crate::screen::tests::TestDisplays::new((limit + 2) as u16);
        let script_path = root.path().join("idle-desktop.sh");
        std::fs::write(&script_path, "#!/bin/sh\nsleep 60\n").expect("write script");
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod script");
        let program = script_path.to_string_lossy().into_owned();

        let rebuild_gate = Arc::new(AtomicBool::new(false));
        let release_rebuild = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        let ready_probe = {
            let rebuild_gate = Arc::clone(&rebuild_gate);
            let release_rebuild = Arc::clone(&release_rebuild);
            let entered_tx = Arc::clone(&entered_tx);
            Arc::new(move |_pid: u32, _address: &crate::ScreenAddress| {
                if !rebuild_gate.load(Ordering::SeqCst) {
                    return true;
                }
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                release_rebuild.load(Ordering::SeqCst)
            })
        };
        let settings = DesktopSettings {
            server: program.clone(),
            window_manager: program.clone(),
            browser: program,
            ibus: None,
            geometry: "640x480".to_owned(),
            frame_rate: 5,
            displays: reserved.range(),
            ready_limit: Duration::from_secs(5),
            banner_limit: Duration::from_millis(200),
        };
        let desktops = Arc::new(Desktops::new_with_ready(root.path(), settings, ready_probe));
        let activities: super::Activities = Default::default();
        let screens: super::Screens = Default::default();
        let controls: super::Controls = Default::default();
        let starts = Arc::new(tokio::sync::Mutex::new(()));
        let capacity = super::DesktopCapacity {
            desktops: &desktops,
            activities: &activities,
            screens: &screens,
            controls: &controls,
            starts: &starts,
        };

        // Fill the computer up to `max_desktops()` and mark every desktop
        // watched so none can be evicted.
        let mut _watchers = Vec::new();
        for index in 0..limit {
            let bot = format!("bot-{index}");
            capacity.admit(&bot).await.expect("initial desktop fits");
            let (cancel, cancelled) = tokio::sync::watch::channel(false);
            _watchers.push(cancelled);
            screens
                .lock()
                .unwrap()
                .insert(format!("session-{index}"), ScreenSession { bot, cancel });
        }
        assert_eq!(desktops.running_bots().len(), limit);

        // Arm the rebuild gate: `admit_and_watch("bot-0")` fails RFB preflight
        // (no socket bound), stops `bot-0` (dropping the table count below the
        // limit), and pauses inside `ensure_locked`'s `wait_ready`.
        rebuild_gate.store(true, Ordering::SeqCst);
        let watching = tokio::spawn({
            let desktops = Arc::clone(&desktops);
            let activities = Arc::clone(&activities);
            let screens = Arc::clone(&screens);
            let controls = Arc::clone(&controls);
            let starts = Arc::clone(&starts);
            async move {
                let capacity = super::DesktopCapacity {
                    desktops: &desktops,
                    activities: &activities,
                    screens: &screens,
                    controls: &controls,
                    starts: &starts,
                };
                capacity.admit_and_watch("bot-0").await
            }
        });
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("attach reached the preflight rebuild")
            .expect("rebuild signal delivered");
        assert_eq!(
            desktops.running_bots().len(),
            limit - 1,
            "bot-0 is temporarily absent from the table during its preflight rebuild"
        );

        // A concurrent admission for a new bot must serialize behind
        // `admit_and_watch`'s `starts` lock rather than slipping into the gap.
        let mut admitting_extra = tokio::spawn({
            let desktops = Arc::clone(&desktops);
            let activities = Arc::clone(&activities);
            let screens = Arc::clone(&screens);
            let controls = Arc::clone(&controls);
            let starts = Arc::clone(&starts);
            async move {
                let capacity = super::DesktopCapacity {
                    desktops: &desktops,
                    activities: &activities,
                    screens: &screens,
                    controls: &controls,
                    starts: &starts,
                };
                capacity.admit("bot-extra").await
            }
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut admitting_extra)
                .await
                .is_err(),
            "concurrent admit must wait while admit_and_watch holds starts across preflight rebuild"
        );

        release_rebuild.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(5), watching)
            .await
            .expect("admit_and_watch finishes")
            .expect("watch task joined");
        let extra_result = tokio::time::timeout(Duration::from_secs(5), admitting_extra)
            .await
            .expect("admit finishes")
            .expect("admit task joined");
        assert_eq!(
            extra_result,
            Err(MAX_DESKTOPS_REACHED.to_owned()),
            "the concurrent admission must be refused once bot-0 is rebuilt"
        );
        assert_eq!(
            desktops.running_bots().len(),
            limit,
            "running desktops never exceed max_desktops()"
        );
        assert!(desktops.address("bot-extra").is_none());

        desktops.shutdown().await;
    }
}
