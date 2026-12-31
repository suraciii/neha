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
pub(crate) mod lease;

pub use control::{
    CONTROL_GRACE, ControlChange, ControlClaim, ControlGrace, ControlRefusal, EndedBotScreens,
    EndedControl, EndedScreen, HeldScreen,
};
pub(crate) use control::{ControlResume, control_resume_drafts, resume_if_free, run_resumed_draft};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use control::{pause_move_for_test, pause_resume_free_for_test};
pub(crate) use lease::RunScreenLeaseGuard;
pub use lease::{ScreenLeaseBusy, ScreenLeaseError, ScreenLeaseHolder, ScreenLeaseKey};

use control::Control;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::clock::Clock;
use neha::id::Id;
use neha_computer::channel::ControlEvent;
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc;

/// What the screen state machine needs from the Space that hosts it.
///
/// The lease and control rules live in this Tier 2 module, while the Space
/// server that owns the handles is Tier 3. The control paths reach the server
/// through this narrow seam instead of holding the server type.
pub(crate) trait ScreenHost: Send + Sync {
    /// The live screen sessions this Space serves.
    fn screens(&self) -> &Screens;
    /// The shared projection and its runtime.
    fn state(&self) -> &neha_record::state::SharedState;
    /// The live Computer link table.
    fn links(&self) -> &crate::computer_link::ComputerLinks;
    /// Wakes one Bot's waiting Runs after a screen change resumes them.
    fn enqueue_bot(&self, bot: Id);
    /// The Worker runtime when this Space hosts Worker-backed Computers.
    fn worker_runtime(&self) -> Option<&Arc<crate::workers::WorkerRuntime>>;
    /// The projected Record store.
    fn store(&self) -> &neha_record_sql::store::ProjectedStore;
}

#[cfg(any(test, feature = "test-support"))]
static ACCOUNT_RELEASE_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Picture-write latencies a test substitutes for one Bot's viewer writes.
#[cfg(any(test, feature = "test-support"))]
static FLOW_LATENCY_SCRIPTS: Mutex<Option<HashMap<Id, std::collections::VecDeque<Duration>>>> =
    Mutex::new(None);

/// Scripts how long a test's next picture writes to one Bot's viewer take.
///
/// The viewer loop asks for the next scripted duration after each picture
/// chunk that feeds the flow policy, whatever its size, so the policy can be
/// exercised without a slow socket or a real wait. Once the script runs out,
/// writes are measured as usual.
#[cfg(any(test, feature = "test-support"))]
pub fn script_viewer_lag_for_test(bot: Id, latencies: impl IntoIterator<Item = Duration>) {
    if let Ok(mut scripts) = FLOW_LATENCY_SCRIPTS.lock() {
        scripts
            .get_or_insert_with(HashMap::new)
            .insert(bot, latencies.into_iter().collect());
    }
}

/// Returns the next scripted picture-write latency for one Bot, if any.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_flow_latency_for_test(bot: Id) -> Option<Duration> {
    let mut scripts = FLOW_LATENCY_SCRIPTS.lock().ok()?;
    let queue = scripts.as_mut()?.get_mut(&bot)?;
    let next = queue.pop_front();
    let empty = queue.is_empty();
    if empty {
        scripts.as_mut()?.remove(&bot);
    }
    next
}

/// The shortest interval between two pointer moves the Space forwards.
///
/// A desktop does not need pointer motion faster than a screen can show it;
/// moves that arrive inside the interval wait and are replaced, so only the
/// freshest position is sent and no position is sent late.
pub const POINTER_INTERVAL: Duration = Duration::from_micros(16_667);

/// What the Space tells a viewer about its screen besides the picture.
///
/// These events travel on their own channel beside the bounded picture
/// channel, so a full picture queue never drops a control, error, or stop
/// notice behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenEvent {
    /// The screen could not be served.
    Failed(String),
    /// The Computer refused one input event without ending the screen.
    InputRejected(String),
    /// The Computer's picture socket closed; the viewer gives the control
    /// channel a brief grace window to deliver `Failed` or `Stopped` before
    /// treating the close as an unexpected disconnect.
    PictureClosed,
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
/// is control, and a viewer sends only these four:
///
/// ```text
/// {"type":"control","action":"claim"}
/// {"type":"control","action":"release"}
/// {"type":"input","event":{"kind":"pointer","x":100,"y":50}}
/// {"type":"vault_fill","entry":"bank","field":"password"}
/// ```
///
/// The event inside an input frame is the Computer's `ControlEvent`: a
/// `pointer` in display coordinates, a `button` press or release, a wheel
/// `delta` (and horizontal `dx`), a `key` by keysym, or submitted `text`. The
/// Space forwards an input frame only while that session holds control and
/// drops every other viewer's silently. A vault fill asks the Space to type one
/// field of the viewer's own Vault entry into the controlled screen: the value
/// is resolved in the Space and never returns to the viewer. A fill is refused
/// with `{"error":"...","code":"not_controlling"}` when the session does not
/// hold control, `text_unsupported` when its Computer cannot take a text event,
/// and `vault_fill_failed` when the entry, field, or value cannot be used. The
/// Space answers a claim or a release with `/api/screens` JSON carrying
/// `{"type":"control","controlled":true}` or `...false`, and answers a refused
/// claim with `{"error":"..."}`. It also states the Computer's input
/// capabilities once per watch as
/// `{"type":"capabilities","text":...,"wheel_x":...,"vault_fill":...,...}`.
/// When the viewer's picture writes fall behind, it also sends an additive
/// flow frame (`{"type":"flow","action":"lower_quality","quality":N}`) or
/// asks it to reconnect (`{"type":"flow","action":"reconnect","code":"lagging"}`)
/// before ending a hard-lagged watch; an older page ignores the frame.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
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
    /// Asks the Space to type one field of the viewer's own Vault entry into
    /// the controlled screen.
    ///
    /// A successful fill sends no frame back; a refusal names a stable code
    /// and never carries the value.
    VaultFill {
        /// The Vault entry's name, owned by the signed-in account.
        entry: String,
        /// The schema field key, or `value` for a schema-less single value.
        field: String,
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

/// How long one picture chunk may take to write to a viewer before the Space
/// treats that write as lagging.
///
/// The Space relays opaque RFB bytes (the Computer reads its VNC socket in
/// 64 KiB pieces), so it cannot drop or merge them without corrupting the
/// stream. How long the viewer's socket takes to accept each chunk is the
/// Space's lag signal: a write at or above this means the viewer is not
/// draining its connection as fast as the Desktop produces frames.
pub const FLOW_SOFT_WRITE_LATENCY: Duration = Duration::from_millis(250);

/// How many picture writes in a row must take at least
/// [`FLOW_SOFT_WRITE_LATENCY`] before the Space asks the viewer for a lower
/// quality.
///
/// A run of slow writes avoids reacting to one scheduling or network spike;
/// a timely write resets the run.
pub const FLOW_SOFT_WRITE_COUNT: u32 = 3;

/// How long one picture write may take before the Space asks the viewer to
/// reconnect at a lower quality and ends the watch.
///
/// It is half of the 10-second write limit that ends a watch whose viewer
/// stopped reading, so a write that crosses it still leaves room to tell the
/// viewer why the picture is ending before the write limit would drop it.
pub const FLOW_HARD_WRITE_LATENCY: Duration = Duration::from_secs(5);

/// The JPEG quality a viewer starts with, following noVNC's default.
pub const FLOW_QUALITY_START: u8 = 6;

/// The smallest picture chunk whose write latency feeds the flow policy.
///
/// A small chunk can complete inside a congested socket's remaining buffer,
/// so a single fast small write does not prove the picture stream recovered.
/// Chunks below this size neither count as soft-slow nor reset a slow run;
/// a small chunk whose own write crosses the hard limit still asks for a
/// reconnect, because no buffer can hide a stall that long.
pub const FLOW_MIN_CHUNK_BYTES: usize = 16 * 1024;

/// How far each sustained lag step lowers the requested JPEG quality.
pub const FLOW_QUALITY_STEP: u8 = 2;

/// The lowest JPEG quality the Space asks for: a picture still worth reading.
pub const FLOW_QUALITY_FLOOR: u8 = 2;

/// The write latencies that separate a timely picture, a lagging one, and one
/// that should end the watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowThresholds {
    /// One write at or above this is slow.
    pub soft_write: Duration,
    /// This many slow writes in a row ask for a lower quality.
    pub soft_writes: u32,
    /// One write at or above this asks the viewer to reconnect.
    pub hard_write: Duration,
}

impl Default for FlowThresholds {
    fn default() -> Self {
        Self {
            soft_write: FLOW_SOFT_WRITE_LATENCY,
            soft_writes: FLOW_SOFT_WRITE_COUNT,
            hard_write: FLOW_HARD_WRITE_LATENCY,
        }
    }
}

/// What the Space asks of one viewer's picture flow after a picture write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowAction {
    /// The write was timely or its slowness is not yet sustained: send nothing.
    None,
    /// Ask the viewer to lower its picture quality to this noVNC level.
    LowerQuality {
        /// The JPEG quality level to apply, in noVNC's 0-9 range.
        quality: u8,
    },
    /// Ask the viewer to reconnect with lower quality; the watch then ends.
    Reconnect,
}

/// One viewer's lag policy: turns how long each full-size picture write took
/// into at most one flow ask.
///
/// The Space cannot see inside the RFB stream, so the policy only uses the
/// duration of each relayed write. Keeping the decision here lets the
/// thresholds and the stepped-down quality be checked without a slow socket.
pub struct FlowPolicy {
    thresholds: FlowThresholds,
    slow_writes: u32,
    quality: u8,
}

impl FlowPolicy {
    /// Starts a policy with the Space's own thresholds and default quality.
    #[must_use]
    pub fn new() -> Self {
        Self::with_thresholds(FlowThresholds::default())
    }

    /// Starts a policy with caller-chosen thresholds.
    #[must_use]
    pub fn with_thresholds(thresholds: FlowThresholds) -> Self {
        Self {
            thresholds,
            slow_writes: 0,
            quality: FLOW_QUALITY_START,
        }
    }

    /// Observes how long one picture write took and returns what to ask.
    ///
    /// A hard write asks for a reconnect at once. Otherwise a sustained run
    /// of soft writes steps the JPEG quality down to its floor, and a timely
    /// write resets the run. At the floor further slow writes keep the watch
    /// alive and ask for nothing more.
    ///
    /// This treats the write as a chunk at least [`FLOW_MIN_CHUNK_BYTES`]
    /// large. Use [`Self::observe_chunk`] when the chunk size is known.
    pub fn observe_write(&mut self, took: Duration) -> FlowAction {
        self.observe_chunk(FLOW_MIN_CHUNK_BYTES, took)
    }

    /// Observes one picture write of `bytes` bytes and returns what to ask.
    ///
    /// A hard write asks for a reconnect whatever the chunk size. A chunk
    /// smaller than [`FLOW_MIN_CHUNK_BYTES`] is otherwise ignored: its soft
    /// write time says too little about a congested stream, so it neither
    /// starts nor clears a slow run.
    pub fn observe_chunk(&mut self, bytes: usize, took: Duration) -> FlowAction {
        if took >= self.thresholds.hard_write {
            self.slow_writes = 0;
            return FlowAction::Reconnect;
        }
        if bytes < FLOW_MIN_CHUNK_BYTES {
            return FlowAction::None;
        }
        if took < self.thresholds.soft_write {
            self.slow_writes = 0;
            return FlowAction::None;
        }
        self.slow_writes = self.slow_writes.saturating_add(1);
        if self.slow_writes < self.thresholds.soft_writes.max(1) {
            return FlowAction::None;
        }
        self.slow_writes = 0;
        let next = self
            .quality
            .saturating_sub(FLOW_QUALITY_STEP)
            .max(FLOW_QUALITY_FLOOR);
        if next >= self.quality {
            return FlowAction::None;
        }
        self.quality = next;
        FlowAction::LowerQuality { quality: next }
    }
}

impl Default for FlowPolicy {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns the additive flow frame that asks a viewer for a lower quality.
///
/// A viewer that predates the frame ignores it like any other unknown text
/// frame; the watch keeps running either way.
#[must_use]
pub fn flow_lower_quality(quality: u8) -> String {
    serde_json::json!({
        "type": "flow",
        "action": "lower_quality",
        "quality": quality,
    })
    .to_string()
}

/// Returns the additive flow frame that asks a viewer to reconnect.
#[must_use]
pub fn flow_reconnect(code: &str) -> String {
    serde_json::json!({
        "type": "flow",
        "action": "reconnect",
        "code": code,
    })
    .to_string()
}

/// One viewer's screen session.
struct Session {
    /// The Computer whose screen it shows.
    computer: Id,
    /// The Bot whose screen it shows.
    bot: Id,
    shared: bool,
    /// Whether this session only holds a control lease (opened by voice pause)
    /// and never relays RFB bytes.
    control_only: bool,
    /// The account watching; only it may take control through this session.
    account: Id,
    /// The viewer's frames, until the Computer's connection takes them.
    from_viewer: Option<mpsc::Receiver<Vec<u8>>>,
    /// Picture chunks the Computer wrote, with bounded backpressure.
    bytes_tx: mpsc::Sender<Vec<u8>>,
    /// Control events for the viewer, independent of the picture queue.
    ///
    /// The channel is unbounded because its events are small and bounded by
    /// control changes and one refusal per refused input; a viewer that
    /// stopped reading is detected by the picture writer and its receiver
    /// closing, never by silently discarding a takeover or stop notice.
    control_tx: mpsc::UnboundedSender<ScreenEvent>,
    /// Ends the relay without depending on its picture queue.
    cancel: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Session>,
    /// The screens a User holds, by Computer and Bot.
    controls: HashMap<(Id, Id), Control>,
    /// Active Run-level screen leases, keyed per Hosted Bot or shared Local Computer.
    run_leases: HashMap<ScreenLeaseKey, ScreenLeaseHolder>,
    /// One ordering guard per active screen.
    ///
    /// Every control change and the Computer notice it sends happen under the
    /// pair's guard, so a claim, a release, the grace's end, a move's end, and
    /// a reconnect's restatement reach the Computer in the order the Space
    /// applied them. Weak pointers keep concurrent callers on the same guard
    /// while reclaiming entries for deleted Computers and Bots once idle.
    guards: HashMap<(Id, Option<Id>), std::sync::Weak<AsyncMutex<()>>>,
}

/// The screens this Space relays, by session.
pub struct Screens {
    state: neha_record::state::SharedState,
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
    /// How long control survives its viewer's disconnect, in milliseconds.
    grace: AtomicU64,
    /// The shortest interval between two forwarded pointer moves, in
    /// microseconds.
    pointer_interval: AtomicU64,
    /// Divisor applied to free-screen resume retry waits (`1` in production).
    resume_free_wait_divisor: AtomicU64,
    /// Initial retry wait before re-attempting a failed grace-expiry append (ms).
    grace_expiry_backoff_ms: AtomicU64,
    /// Cap on grace-expiry append retry waits (ms).
    grace_expiry_max_backoff_ms: AtomicU64,
    /// The in-flight screenshot captures one Bot's voice conversation started.
    ///
    /// The Talker runs one capture per conversation at a time; this gate also
    /// bounds the whole Space so a burst of conversations cannot pile captures
    /// on one Computer, and enforces a minimum interval between captures.
    inspect: Mutex<InspectGate>,
}

/// The bounded screenshot captures a Space admits at once.
#[derive(Default)]
struct InspectGate {
    /// The `(chat, bot)` conversations with a capture in flight.
    in_flight: HashSet<(Id, Id)>,
    /// When each `(chat, bot)` conversation last began a capture.
    last: HashMap<(Id, Id), Instant>,
    /// How many captures are in flight across the Space.
    global: usize,
}

/// How many screenshot captures one Space admits at once.
const MAX_INSPECT_IN_FLIGHT: usize = 2;

/// The shortest interval between two screenshot captures of one conversation.
const INSPECT_MIN_INTERVAL: Duration = Duration::from_secs(1);

/// One admitted screenshot capture, released when its call ends.
pub(crate) struct ScreenInspectGuard<'a> {
    screens: &'a Screens,
    key: (Id, Id),
}

impl Drop for ScreenInspectGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut gate) = self.screens.inspect.lock()
            && gate.in_flight.remove(&self.key)
        {
            gate.global = gate.global.saturating_sub(1);
        }
    }
}

impl Default for Screens {
    fn default() -> Self {
        Self {
            // A fixture starts with an empty projection; a real Space replaces
            // it with the one its record projects in `Screens::with_state`.
            // The screen key still comes from a real state, so a poisoned
            // projection can never be mistaken for a fresh one.
            state: neha_record::state::SharedState::new(
                neha_record::state::HotControlState::default(),
                Arc::new(neha_record::state::FatalHandlers::default()),
            ),
            clock: Arc::new(crate::clock::SystemClock),
            inner: Mutex::new(Inner::default()),
            grace: AtomicU64::new(CONTROL_GRACE.as_millis() as u64),
            pointer_interval: AtomicU64::new(POINTER_INTERVAL.as_micros() as u64),
            resume_free_wait_divisor: AtomicU64::new(1),
            grace_expiry_backoff_ms: AtomicU64::new(
                control::DEFAULT_GRACE_EXPIRY_BACKOFF.as_millis() as u64,
            ),
            grace_expiry_max_backoff_ms: AtomicU64::new(
                control::DEFAULT_GRACE_EXPIRY_MAX_BACKOFF.as_millis() as u64,
            ),
            inspect: Mutex::new(InspectGate::default()),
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
    /// Picture chunks from the Computer, with bounded backpressure.
    pub to_viewer: mpsc::Receiver<Vec<u8>>,
    /// Control events for the viewer, never queued behind pictures.
    pub control_events: mpsc::UnboundedReceiver<ScreenEvent>,
    /// Ends the relay when the session is taken away.
    pub cancelled: tokio::sync::watch::Receiver<bool>,
    /// Whether this viewer takes back control its account left waiting.
    ///
    /// A reconnected viewer inherits the account's control without claiming
    /// it again: control belongs to the User, not to the socket that took it.
    pub inherited_control: bool,
}

/// The Computer's end of one viewer's screen session.
///
/// The picture travels on the bounded byte channel; control events travel on
/// the independent event channel, so filling the picture queue cannot drop a
/// takeover, refusal, or stop notice.
pub struct ScreenRelay {
    /// Picture chunks relayed to the viewer, with bounded backpressure.
    pub bytes_tx: mpsc::Sender<Vec<u8>>,
    /// Control events relayed to the viewer.
    pub control_tx: mpsc::UnboundedSender<ScreenEvent>,
    /// Frames the viewer sends, until the Computer's connection takes them.
    pub from_viewer: mpsc::Receiver<Vec<u8>>,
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
    #[cfg(test)]
    pub(crate) fn with_state(state: neha_record::state::SharedState) -> Self {
        Self::with_state_and_clock(state, Arc::new(crate::clock::SystemClock))
    }

    pub(crate) fn with_state_and_clock(
        state: neha_record::state::SharedState,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            state,
            clock,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    pub(crate) fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub(crate) fn scale_resume_free_wait(&self, wait: Duration) -> Duration {
        let divisor = self.resume_free_wait_divisor.load(Ordering::Relaxed).max(1);
        let divisor = u32::try_from(divisor).unwrap_or(u32::MAX);
        wait / divisor
    }

    pub(crate) fn grace_expiry_backoff(&self) -> Duration {
        Duration::from_millis(self.grace_expiry_backoff_ms.load(Ordering::Relaxed))
    }

    pub(crate) fn grace_expiry_max_backoff(&self) -> Duration {
        Duration::from_millis(self.grace_expiry_max_backoff_ms.load(Ordering::Relaxed))
    }

    /// Shortens screen retry backoffs on this instance for fast test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_fast_timings_for_test(&self) {
        self.resume_free_wait_divisor.store(50, Ordering::Relaxed);
        self.grace_expiry_backoff_ms.store(5, Ordering::Relaxed);
        self.grace_expiry_max_backoff_ms
            .store(50, Ordering::Relaxed);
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
        let (bytes_tx, to_viewer) = mpsc::channel(SCREEN_QUEUE);
        let (control_tx, control_events) = mpsc::unbounded_channel();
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
                    control_only: false,
                    from_viewer: Some(from_viewer),
                    bytes_tx,
                    control_tx,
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
            to_viewer,
            control_events,
            cancelled,
            inherited_control,
        }
    }

    /// Opens an internal control-only session (no RFB relay) for a voice pause
    /// and returns its session identifier.
    pub(crate) fn open_control_only(
        &self,
        computer: Id,
        bot: Id,
        account: Id,
        shared: bool,
    ) -> String {
        let session = Id::new().to_string();
        let (bytes_tx, _to_viewer) = mpsc::channel(1);
        let (control_tx, _control_events) = mpsc::unbounded_channel();
        let (cancel, _cancelled) = tokio::sync::watch::channel(false);
        if let Ok(mut inner) = self.inner.lock() {
            inner.sessions.insert(
                session.clone(),
                Session {
                    computer,
                    bot,
                    account,
                    shared,
                    control_only: true,
                    from_viewer: None,
                    bytes_tx,
                    control_tx,
                    cancel,
                },
            );
        }
        session
    }

    /// Hands the Computer's connection the other end of a session.
    ///
    /// A Computer may only attach to its own sessions: a session names the
    /// Computer when it opens, and the channel that carries it is already
    /// authenticated as that Computer.
    pub fn attach(&self, session: &str, computer: Id) -> Option<ScreenRelay> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.sessions.get_mut(session)?;
        if entry.computer != computer {
            return None;
        }
        let from_viewer = entry.from_viewer.take()?;
        Some(ScreenRelay {
            bytes_tx: entry.bytes_tx.clone(),
            control_tx: entry.control_tx.clone(),
            from_viewer,
        })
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
                .map(|entry| entry.control_tx.clone())
        });
        if let Some(sender) = sender {
            // A viewer that stopped reading is gone; its receiver closed and
            // the session is closed by its own task. An open viewer never
            // loses a control event to a full picture queue.
            let _ = sender.send(event);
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
                    .filter(|entry| !entry.control_only)
                    .map(|entry| (entry.computer, entry.bot))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns whether `session` is a live control-only session owned by
    /// `account`.
    #[must_use]
    pub(crate) fn is_control_only_for(&self, session: &str, account: Id) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| {
                inner
                    .sessions
                    .get(session)
                    .map(|entry| entry.control_only && entry.account == account)
            })
            .unwrap_or(false)
    }

    /// Admits one screenshot capture for a `(chat, bot)` conversation, or
    /// refuses it when the conversation or the Space is already at its bound.
    ///
    /// The caller holds the returned guard for the whole capture. A refused
    /// admission maps to the stable `too_many_requests` refusal.
    pub(crate) fn begin_screen_inspect(&self, chat: Id, bot: Id) -> Option<ScreenInspectGuard<'_>> {
        let mut gate = self.inspect.lock().ok()?;
        let key = (chat, bot);
        if gate.in_flight.contains(&key) || gate.global >= MAX_INSPECT_IN_FLIGHT {
            return None;
        }
        let now = self.clock.monotonic_now();
        if gate
            .last
            .get(&key)
            .is_some_and(|at| now.saturating_duration_since(*at) < INSPECT_MIN_INTERVAL)
        {
            return None;
        }
        gate.in_flight.insert(key);
        gate.global += 1;
        gate.last.insert(key, now);
        Some(ScreenInspectGuard { screens: self, key })
    }

    /// Cancels every screen reader belonging to one Account, then settles any
    /// held or reconnect-grace control through the recorded release path.
    ///
    /// Readers stop immediately. A failed release leaves the lease in place for
    /// an idempotent cleanup retry instead of stranding a Run waiting on it.
    pub(crate) async fn close_account<S: ScreenHost + ?Sized>(
        &self,
        server: &Arc<S>,
        account: Id,
    ) -> Result<usize, neha_record_sql::store::StoreError> {
        let (sessions, mut controls) = {
            let Ok(inner) = self.inner.lock() else {
                return Ok(0);
            };
            let sessions = inner
                .sessions
                .iter()
                .filter(|(_, entry)| entry.account == account)
                .map(|(session, _)| session.clone())
                .collect::<Vec<_>>();
            let controls = inner
                .controls
                .iter()
                .filter(|(_, control)| control.account == account)
                .map(|(&(computer, bot), _)| (computer, bot))
                .collect::<Vec<_>>();
            (sessions, controls)
        };
        let cancelled = sessions.len();
        if let Ok(mut inner) = self.inner.lock() {
            for session in sessions {
                if let Some(entry) = inner.sessions.remove(&session) {
                    let _ = entry.cancel.send(true);
                    let _ = entry.control_tx.send(ScreenEvent::Stopped);
                }
            }
        }
        controls.sort_unstable();
        controls.dedup();
        for (computer, bot) in controls {
            let Ok(ordering) = self.lock_control(computer, bot).await else {
                // The Space is closing: the remaining controls stay in the
                // record for the next process to recover.
                return Ok(cancelled);
            };
            let Some(change) = self.release_held_intent(computer, bot, account) else {
                continue;
            };
            #[cfg(any(test, feature = "test-support"))]
            pause_account_release(account).await;
            let settled = control::control_resume_drafts(server.state(), computer, bot)?;
            let resumed = control::record_control_change(server, &change, settled).await?;
            self.release_held(computer, bot, account);
            control::notify_control_change(server.links(), server.state(), &change);
            drop(ordering);
            for bot in resumed {
                server.enqueue_bot(bot);
            }
        }
        Ok(cancelled)
    }

    /// Ends every screen this Computer serves, and with them the control a
    /// User still holds or may reconnect to.
    ///
    /// A forced stop takes the desktop down: its viewers cannot go on watching
    /// a screen no Worker answers, and a held screen, or one inside its
    /// reconnect grace, is demand that would wake the Computer right again.
    /// The caller ends the Computer's active Runs before this, so nothing is
    /// waiting for a resume and no control change reaches the record: this is
    /// the one release path that does not wake a Run.
    pub(crate) fn release_computer(&self, computer: Id) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let sessions = inner
            .sessions
            .iter()
            .filter(|(_, entry)| entry.computer == computer)
            .map(|(session, _)| session.clone())
            .collect::<Vec<_>>();
        for session in sessions {
            if let Some(entry) = inner.sessions.remove(&session) {
                // The relay's own signal ends it even when its picture queue
                // is full; the event is a courtesy for a viewer still reading.
                let _ = entry.cancel.send(true);
                let _ = entry.control_tx.send(ScreenEvent::Stopped);
            }
        }
        inner.controls.retain(|(held, _), _| *held != computer);
        inner.run_leases.retain(|key, _| key.computer() != computer);
    }

    /// Pauses one Account's recorded screen-control release for tests.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(dead_code)]
    pub(crate) fn pause_account_release_for_test(
        account: Id,
    ) -> neha_record::pause::PauseGuard<Id> {
        ACCOUNT_RELEASE_PAUSES.arm(account)
    }

    /// The shortest interval between two pointer moves the Space forwards.
    #[must_use]
    pub fn pointer_interval(&self) -> Duration {
        Duration::from_micros(self.pointer_interval.load(Ordering::Relaxed))
    }

    /// Returns how many picture chunks wait for one viewer, for a test that
    /// fills the bounded picture queue before a control event.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn picture_backlog_for_test(&self, session: &str) -> usize {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| {
                inner
                    .sessions
                    .get(session)
                    .map(|entry| SCREEN_QUEUE - entry.bytes_tx.capacity())
            })
            .unwrap_or(0)
    }

    /// Changes the pointer interval, so a test can observe a coalesced move.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_pointer_interval(&self, interval: Duration) {
        self.pointer_interval
            .store(interval.as_micros() as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod departure_tests {
    use super::*;
    use crate::home::Home;
    use crate::server::SpaceServer;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::seq::Seq;
    use neha::surface::ServerFrame;
    use neha_record_sql::store::AppendRequest;
    use serde_json::json;

    type TestSocket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn next_socket_frame(socket: &mut TestSocket) -> Option<ServerFrame> {
        use futures_util::StreamExt as _;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
                .await
                .expect("a socket frame");
            match message {
                Some(Ok(Message::Text(text))) => {
                    return Some(serde_json::from_str(text.as_str()).expect("a server frame"));
                }
                Some(Ok(Message::Close(_))) | None => return None,
                Some(Ok(_)) => {}
                Some(Err(error)) => panic!("the socket failed: {error}"),
            }
        }
    }

    #[tokio::test]
    async fn account_departure_records_a_screen_release_and_resumes_the_waiting_run() {
        let directory = tempfile::tempdir().unwrap();
        let server = Arc::new(
            SpaceServer::open(Home::open(directory.path()).unwrap())
                .await
                .unwrap(),
        );
        let owner = server
            .identity
            .create_delegated_account("neha-host", "test:owner", "Owner", neha::role::Role::Owner)
            .await
            .unwrap();
        let other = server
            .identity
            .create_delegated_account("neha-host", "test:other", "Other", neha::role::Role::Member)
            .await
            .unwrap();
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
                "screen-departure-seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        user,
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(other.id),
                        json!({"display_name": "Other", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        user,
                        json!({
                            "computer": computer,
                            "owner": other.id,
                            "kind": "managed",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        user,
                        json!({
                            "bot": bot,
                            "owner": other.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        user,
                        json!({"chat": chat, "owner": other.id, "bot": bot}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                        .acting(other.id),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data.clone())
                        .acting(other.id),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({"run": run, "reason": "control"}),
                    )
                    .acting(other.id),
                ],
            ))
            .await
            .unwrap();
        let viewer = server.screens.open(computer, bot, owner.id);
        let mut cancelled = viewer.cancelled;
        assert!(matches!(
            control::claim_control_with_pause(&server, &viewer.session, owner.id, |_| async {})
                .await,
            control::ClaimOutcome::Claimed
        ));
        assert!(server.screens.controlled(computer, bot));
        assert_eq!(
            server.state.read().unwrap().runs[&run].status,
            neha_record::state::RunStatus::Waiting
        );

        server.end_delegated_sessions(owner.id).await.unwrap();

        tokio::time::timeout(Duration::from_secs(1), cancelled.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(*cancelled.borrow());
        assert!(!server.screens.controlled(computer, bot));
        let events = server
            .store
            .reader()
            .events_from(Seq::ZERO, 1000)
            .await
            .unwrap();
        assert!(events.events.iter().any(|event| {
            event.kind == EventKind::ScreenControl
                && event.data["action"] == json!("released")
                && event.data["controller"] == json!(owner.id.to_string())
        }));
        assert!(events.events.iter().any(|event| {
            event.kind == EventKind::RunResumed
                && event.data["run"] == json!(run.to_string())
                && event.data["reason"] == json!("control")
        }));
    }

    #[tokio::test]
    async fn a_stalled_screen_release_does_not_delay_command_socket_revocation() {
        use futures_util::SinkExt as _;
        use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
        use tokio_tungstenite::tungstenite::Message;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let directory = tempfile::tempdir().unwrap();
        let running = crate::space::start::start(Home::open(directory.path()).unwrap(), 0)
            .await
            .unwrap();
        let server = &running.server;
        let signed_in = crate::server::test_support::sign_in(&running, "Owner").await;
        let owner: crate::identity::Account =
            serde_json::from_value(signed_in["account"].clone()).unwrap();
        let token = signed_in["token"].as_str().unwrap();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "stalled-screen-release-seed",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "managed",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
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
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
        let viewer = server.screens.open(computer, bot, owner.id);
        assert!(matches!(
            control::claim_control_with_pause(server, &viewer.session, owner.id, |_| async {})
                .await,
            control::ClaimOutcome::Claimed
        ));

        let socket_url = format!("ws://{}/api/socket", running.addr);
        let mut request = socket_url
            .into_client_request()
            .expect("a command socket request");
        request.headers_mut().insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("the bearer token"),
        );
        let (mut socket, _) = tokio_tungstenite::connect_async(request)
            .await
            .expect("the command socket");
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: PROTOCOL_VERSION,
                    capabilities: Vec::new(),
                    time_zone: None,
                    release: None,
                })
                .expect("a hello frame")
                .into(),
            ))
            .await
            .expect("the hello");
        assert!(matches!(
            next_socket_frame(&mut socket).await,
            Some(ServerFrame::Hello { .. })
        ));
        let cursor = server.store.last_seq().await.unwrap();
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Subscribe {
                    id: Id::new(),
                    cursor: Some(cursor),
                    tail: false,
                    limit: Some(1),
                })
                .expect("a subscribe frame")
                .into(),
            ))
            .await
            .expect("the subscription");
        loop {
            if matches!(
                next_socket_frame(&mut socket).await,
                Some(ServerFrame::Snapshot { .. })
            ) {
                break;
            }
        }

        let pause = Screens::pause_account_release_for_test(owner.id);
        let cleaning = Arc::clone(server);
        let cleanup = tokio::spawn(async move { cleaning.end_delegated_sessions(owner.id).await });
        tokio::time::timeout(Duration::from_secs(1), pause.reached())
            .await
            .expect("the recorded release stalls");
        assert!(!cleanup.is_finished());
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                match next_socket_frame(&mut socket).await {
                    Some(ServerFrame::Error { code, .. }) => {
                        assert_eq!(code, neha::error::ErrorCode::Unauthorized);
                        return;
                    }
                    None => return,
                    Some(_) => {}
                }
            }
        })
        .await
        .expect("the command socket closes while release is stalled");
        assert!(!cleanup.is_finished());
        pause.release();
        cleanup
            .await
            .expect("cleanup completes")
            .expect("the recorded release settles");
        running.shutdown().await;
    }
}

#[cfg(any(test, feature = "test-support"))]
async fn pause_account_release(account: Id) {
    ACCOUNT_RELEASE_PAUSES.hit(&account).await;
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
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use neha::id::Id;

    use super::{
        CONTROL_GRACE, FLOW_HARD_WRITE_LATENCY, FLOW_MIN_CHUNK_BYTES, FLOW_QUALITY_FLOOR,
        FLOW_QUALITY_START, FLOW_QUALITY_STEP, FLOW_SOFT_WRITE_COUNT, FLOW_SOFT_WRITE_LATENCY,
        FlowAction, FlowPolicy, FlowThresholds, INSPECT_MIN_INTERVAL, PointerThrottle,
        SCREEN_QUEUE, ScreenEvent, Screens, ViewerFrame, flow_lower_quality, flow_reconnect,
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
        let super::ScreenRelay {
            bytes_tx,
            control_tx,
            mut from_viewer,
        } = screens
            .attach(&viewer.session, computer)
            .expect("the session belongs to this Computer");
        viewer.to_computer.send(vec![1, 2, 3]).await.expect("sent");
        assert_eq!(from_viewer.recv().await, Some(vec![1, 2, 3]));
        bytes_tx.send(vec![9]).await.expect("sent");
        assert_eq!(viewer.to_viewer.recv().await, Some(vec![9]));
        control_tx.send(ScreenEvent::ControlReleased).expect("sent");
        assert_eq!(
            viewer.control_events.recv().await,
            Some(ScreenEvent::ControlReleased)
        );
        let closed = screens.close(&viewer.session).expect("the session ends");
        assert_eq!((closed.computer, closed.bot), (computer, bot));
        assert!(screens.close(&viewer.session).is_none());
    }

    #[test]
    fn releasing_a_computer_ends_its_screens_and_control_and_leaves_others_alone() {
        let screens = screens();
        let computer = Id::new();
        let other = Id::new();
        let account = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();

        // One viewer holds this Computer's screen, another watches it without
        // control, and a third Computer keeps a control of its own.
        let held = viewer(&screens, computer, bot, account);
        screens.claim(&held.session).expect("the screen is free");
        let mut watching = viewer(&screens, computer, Id::new(), Id::new());
        let elsewhere = viewer(&screens, other, other_bot, account);
        screens
            .claim(&elsewhere.session)
            .expect("its own screen is free");

        // The account's viewer leaves inside its reconnect grace: the screen
        // is held with nothing connected, which still keeps the Worker up.
        let closed = screens.close(&held.session).expect("the session ends");
        assert!(closed.grace.is_some());
        assert!(screens.grace_deadline(computer, bot).is_some());

        screens.release_computer(computer);

        assert!(*watching.cancelled.borrow(), "the viewer is told to stop");
        assert_eq!(
            watching.control_events.try_recv(),
            Ok(ScreenEvent::Stopped),
            "the viewer learns why its screen ended"
        );
        assert!(screens.close(&watching.session).is_none());
        assert!(screens.grace_deadline(computer, bot).is_none());
        assert!(screens.held_on(computer).is_empty());
        assert_eq!(
            screens.held(),
            [(other, other_bot)],
            "another Computer keeps the control a User holds"
        );
        assert_eq!(screens.watched_bots(), [(other, other_bot)]);
        assert_eq!(
            screens.control_target(&elsewhere.session),
            Some((other, other_bot))
        );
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
        let event = viewer
            .control_events
            .try_recv()
            .expect("the report is queued");
        assert_eq!(
            event,
            ScreenEvent::Failed("the screen did not start".to_owned())
        );
    }

    #[test]
    fn a_full_picture_queue_leaves_the_control_channel_free() {
        let screens = screens();
        let computer = Id::new();
        let mut viewer = viewer(&screens, computer, Id::new(), Id::new());
        let relay = screens
            .attach(&viewer.session, computer)
            .expect("the session belongs to this Computer");
        for index in 0..SCREEN_QUEUE {
            relay
                .bytes_tx
                .try_send(vec![index as u8])
                .expect("the picture queue takes its bound");
        }
        assert!(relay.bytes_tx.try_send(vec![0]).is_err());
        assert_eq!(
            screens.picture_backlog_for_test(&viewer.session),
            SCREEN_QUEUE
        );

        screens.report(&viewer.session, computer, ScreenEvent::Stopped);
        assert_eq!(
            viewer.control_events.try_recv(),
            Ok(ScreenEvent::Stopped),
            "a full picture queue never delays a control event"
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
    fn a_sustained_slow_picture_lowers_quality_and_a_timely_write_resets_the_run() {
        let mut policy = FlowPolicy::new();
        let slow = FLOW_SOFT_WRITE_LATENCY;
        let timely = FLOW_SOFT_WRITE_LATENCY - Duration::from_millis(1);

        // Fewer slow writes than the streak need ask for nothing.
        for _ in 0..FLOW_SOFT_WRITE_COUNT - 1 {
            assert_eq!(policy.observe_write(slow), FlowAction::None);
        }
        // One timely write clears the streak.
        assert_eq!(policy.observe_write(timely), FlowAction::None);
        for _ in 0..FLOW_SOFT_WRITE_COUNT - 1 {
            assert_eq!(policy.observe_write(slow), FlowAction::None);
        }
        // The slow write that completes the sustained run steps the quality
        // down by one step from noVNC's default.
        assert_eq!(
            policy.observe_write(slow),
            FlowAction::LowerQuality {
                quality: FLOW_QUALITY_START - FLOW_QUALITY_STEP,
            }
        );
    }

    #[test]
    fn fast_picture_writes_never_ask_for_anything() {
        let mut policy = FlowPolicy::new();
        for _ in 0..64 {
            assert_eq!(
                policy.observe_write(FLOW_SOFT_WRITE_LATENCY - Duration::from_millis(1)),
                FlowAction::None
            );
        }
    }

    #[test]
    fn a_small_fast_chunk_does_not_reset_a_slow_run() {
        let mut policy = FlowPolicy::new();
        for _ in 0..FLOW_SOFT_WRITE_COUNT - 1 {
            assert_eq!(
                policy.observe_write(FLOW_SOFT_WRITE_LATENCY),
                FlowAction::None
            );
        }
        // A tiny chunk can complete inside a congested socket's spare buffer,
        // so its fast write neither proves recovery nor clears the slow run.
        assert_eq!(
            policy.observe_chunk(128, FLOW_SOFT_WRITE_LATENCY - Duration::from_millis(1)),
            FlowAction::None
        );
        // A small slow chunk is not evidence of sustained lag either.
        assert_eq!(
            policy.observe_chunk(128, FLOW_SOFT_WRITE_LATENCY),
            FlowAction::None
        );
        assert_eq!(
            policy.observe_chunk(FLOW_MIN_CHUNK_BYTES, FLOW_SOFT_WRITE_LATENCY),
            FlowAction::LowerQuality {
                quality: FLOW_QUALITY_START - FLOW_QUALITY_STEP,
            },
            "the slow run survives small chunks and completes on a full chunk"
        );
    }

    #[test]
    fn an_extremely_slow_small_chunk_still_asks_for_reconnect() {
        let mut policy = FlowPolicy::new();
        assert_eq!(
            policy.observe_chunk(0, FLOW_HARD_WRITE_LATENCY),
            FlowAction::Reconnect,
            "a small chunk that took the hard limit long still ends the watch"
        );
        assert_eq!(
            policy.observe_chunk(
                FLOW_MIN_CHUNK_BYTES - 1,
                FLOW_HARD_WRITE_LATENCY + Duration::from_secs(1)
            ),
            FlowAction::Reconnect
        );
        assert_eq!(
            policy.observe_chunk(
                FLOW_MIN_CHUNK_BYTES - 1,
                FLOW_HARD_WRITE_LATENCY - Duration::from_millis(1)
            ),
            FlowAction::None,
            "the soft-window boundary for a small chunk is unchanged"
        );
    }

    #[test]
    fn quality_steps_are_bounded_at_the_floor_and_keep_the_watch() {
        let mut policy = FlowPolicy::new();
        let slow = FLOW_SOFT_WRITE_LATENCY;
        let mut expected = FLOW_QUALITY_START;
        loop {
            for _ in 0..FLOW_SOFT_WRITE_COUNT - 1 {
                assert_eq!(policy.observe_write(slow), FlowAction::None);
            }
            let action = policy.observe_write(slow);
            let next = (expected - FLOW_QUALITY_STEP).max(FLOW_QUALITY_FLOOR);
            if next < expected {
                assert_eq!(
                    action,
                    FlowAction::LowerQuality { quality: next },
                    "each sustained run steps quality down once"
                );
                expected = next;
            } else {
                assert_eq!(
                    action,
                    FlowAction::None,
                    "at the floor the watch stays alive and asks for no more"
                );
                break;
            }
        }
        assert_eq!(expected, FLOW_QUALITY_FLOOR);
    }

    #[test]
    fn a_hard_picture_write_asks_for_reconnect() {
        let mut policy = FlowPolicy::new();
        assert_eq!(
            policy.observe_write(FLOW_HARD_WRITE_LATENCY),
            FlowAction::Reconnect
        );
        // A hard write after a soft streak asks for the reconnect at once,
        // without first asking for a lower quality.
        let mut policy = FlowPolicy::new();
        assert_eq!(
            policy.observe_write(FLOW_SOFT_WRITE_LATENCY),
            FlowAction::None
        );
        assert_eq!(
            policy.observe_write(FLOW_HARD_WRITE_LATENCY + Duration::from_secs(1)),
            FlowAction::Reconnect
        );
    }

    #[test]
    fn flow_thresholds_are_configurable() {
        let mut policy = FlowPolicy::with_thresholds(FlowThresholds {
            soft_write: Duration::from_millis(10),
            soft_writes: 2,
            hard_write: Duration::from_millis(50),
        });
        assert_eq!(
            policy.observe_write(Duration::from_millis(9)),
            FlowAction::None
        );
        assert_eq!(
            policy.observe_write(Duration::from_millis(10)),
            FlowAction::None
        );
        assert_eq!(
            policy.observe_write(Duration::from_millis(10)),
            FlowAction::LowerQuality { quality: 4 }
        );
        assert_eq!(
            policy.observe_write(Duration::from_millis(50)),
            FlowAction::Reconnect
        );
    }

    #[test]
    fn flow_frames_name_the_ask_without_touching_the_watch() {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&flow_lower_quality(4)).unwrap(),
            serde_json::json!({
                "type": "flow",
                "action": "lower_quality",
                "quality": 4,
            })
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&flow_reconnect("lagging")).unwrap(),
            serde_json::json!({
                "type": "flow",
                "action": "reconnect",
                "code": "lagging",
            })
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
        let fill: ViewerFrame =
            serde_json::from_str(r#"{"type":"vault_fill","entry":"bank","field":"password"}"#)
                .unwrap();
        assert_eq!(
            fill,
            ViewerFrame::VaultFill {
                entry: "bank".to_owned(),
                field: "password".to_owned(),
            }
        );
        // A fill names both its entry and its field, and neither frame takes
        // fields the protocol does not declare.
        assert!(
            serde_json::from_str::<ViewerFrame>(r#"{"type":"vault_fill","entry":"bank"}"#).is_err()
        );
        assert!(
            serde_json::from_str::<ViewerFrame>(
                r#"{"type":"vault_fill","entry":"bank","field":"password","extra":true}"#
            )
            .is_err()
        );
        // The picture is binary, so a text frame is never anything else.
        assert!(serde_json::from_str::<ViewerFrame>(r#"{"type":"picture"}"#).is_err());
        assert_eq!(
            super::control_state(true),
            r#"{"controlled":true,"type":"control"}"#
        );
    }

    #[test]
    fn screen_inspect_cooldown_and_control_grace_follow_manual_clock() {
        let clock = Arc::new(neha::clock::ManualClock::default());
        let screens = Screens::with_clock(Arc::clone(&clock) as Arc<dyn neha::clock::Clock>);
        let chat = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let account = Id::new();

        // Screen inspect cooldown follows ManualClock.
        {
            let _guard = screens
                .begin_screen_inspect(chat, bot)
                .expect("first inspect admitted");
        }
        assert!(
            screens.begin_screen_inspect(chat, bot).is_none(),
            "cooldown blocks immediate second inspect"
        );
        clock.advance(INSPECT_MIN_INTERVAL - Duration::from_millis(1));
        assert!(
            screens.begin_screen_inspect(chat, bot).is_none(),
            "cooldown still active 1ms before interval"
        );
        clock.advance(Duration::from_millis(1));
        assert!(
            screens.begin_screen_inspect(chat, bot).is_some(),
            "inspect admitted once ManualClock reaches INSPECT_MIN_INTERVAL"
        );

        // Control reconnect grace follows ManualClock.
        let first = screens.open(computer, bot, account);
        screens.claim(&first.session).expect("claim succeeds");
        screens.close(&first.session).expect("close enters grace");
        let second = screens.open(computer, bot, account);
        clock.advance(CONTROL_GRACE - Duration::from_millis(1));
        assert!(
            screens.inherit(&second.session),
            "reconnect inside ManualClock grace inherits control"
        );
        screens
            .close(&second.session)
            .expect("close re-enters grace");
        let third = screens.open(computer, bot, account);
        clock.advance(CONTROL_GRACE);
        assert!(
            !screens.inherit(&third.session),
            "reconnect at or past ManualClock grace is refused"
        );
    }
}
