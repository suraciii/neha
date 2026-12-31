//! The live control channel to each real Computer.
//!
//! A Computer connects out over one WebSocket. The Space keeps the sending
//! half in a [`ComputerLink`] and routes every action and every file request
//! through it: the Space assigns an id, the Computer's answer names that id,
//! and the waiting request resolves with it.
//!
//! One channel serves one Computer and carries the work of every Bot on it, so
//! each frame names its Bot. A channel that goes away fails every pending
//! request with [`OFFLINE`] and marks the Computer offline; when a Computer
//! reconnects before the old connection noticed, the new link replaces it and
//! the old one fails its own requests.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long automatic discovery skips a Computer MCP server after a failure.
///
/// A broken local server must not cost ordinary chat a cold start every Run;
/// an explicit `load_tools` request still tries immediately.
pub const MCP_DISCOVERY_FAILURE_COOLDOWN: Duration = Duration::from_secs(30);

/// Returns at most `max_bytes` of `text`, ending on a character boundary.
pub(crate) fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The longest Computer MCP configuration error a greeting may report.
pub(crate) const MAX_MCP_ERROR_BYTES: usize = 1024;

/// The result of one shared Computer MCP tool-list cold start.
type McpListResult = Result<Vec<McpToolInfo>, String>;
/// One receiver of a shared Computer MCP tool-list cold start.
type McpListFlight = watch::Receiver<Option<McpListResult>>;

/// Tracks active `McpList` flights and the newest flight id per server so a
/// superseded non-live flight cannot overwrite a newer live flight's outcome.
#[derive(Default)]
struct McpListFlights {
    active: HashMap<String, McpListFlightEntry>,
    latest_id: HashMap<String, u64>,
}

impl McpListFlights {
    fn clear(&mut self) {
        self.active.clear();
        self.latest_id.clear();
    }

    fn is_superseded(&self, server: &str, flight_id: Option<u64>) -> bool {
        let Some(fid) = flight_id else {
            return false;
        };
        self.latest_id
            .get(server)
            .is_some_and(|&latest| latest != fid)
    }
}
struct McpListFlightEntry {
    receiver: McpListFlight,
    /// Whether this flight asked the daemon to bypass its cached tool list.
    live: bool,
    /// Unique request id for this flight so a stale drop guard never removes a
    /// newer flight that replaced it.
    flight_id: u64,
}

/// Bounds one Computer MCP configuration error to a safe UTF-8 byte length.
pub(crate) fn bounded_mcp_error(error: Option<String>) -> Option<String> {
    error.map(|error| truncate_utf8_bytes(&error, MAX_MCP_ERROR_BYTES).to_owned())
}

/// The longest managed office Python path a greeting may report.
pub const MAX_OFFICE_PYTHON_BYTES: usize = 512;

/// Returns whether a greeting's managed office Python path may be shown.
///
/// The path enters a Bot's prompt and may be handed to a shell, so it must be
/// non-empty, carry no control characters, and stay within
/// [`MAX_OFFICE_PYTHON_BYTES`].
pub(crate) fn valid_office_python(path: &str) -> bool {
    !path.trim().is_empty()
        && path.len() <= MAX_OFFICE_PYTHON_BYTES
        && !path.chars().any(char::is_control)
}

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::computer::{
    APP_AUTH_CAPABILITY, CODING_CONVERSATION_CAPABILITY, COMPUTER_MCP_CAPABILITY,
    ChannelCapabilities, REMOTE_UPDATE_CAPABILITY, ResolvedAppTarget, ScreenCommand,
    classify_computer_build,
};
use neha::id::Id;
use neha::record::ScreenGeometry;
use neha_computer::channel::{
    CHANNEL_VERSION, ComputerMcpServerConfig, DeviceFrame, HostFrame, McpContentBlock,
    McpServerInfo, McpServerState, McpToolInfo, PlatformOs, WirePicture,
};
use neha_computer::{
    Action, ActionResult, ActionStatus, ComputerFeature, ComputerUpdateCapability,
    ComputerUpdateProgress, ComputerUpdateStatus, UpdateStage, UpdateUnavailableReason,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};

/// Why a request failed because its Computer left.
pub const OFFLINE: &str = "the Computer went offline";

/// How many frames may wait for one Computer's WebSocket writer.
pub const FRAME_QUEUE: usize = 64;

/// The most pictures one document result may carry from a Computer.
///
/// This is the document engine's own render bound: the engine never renders
/// more pages than that, so a frame above it is not a render the Space asked
/// for. Such a frame is refused as a whole instead of decoded, so a paired
/// Computer cannot push an unbounded batch of pictures into one Model turn.
pub const MAX_DOCUMENT_PICTURES: usize = neha_computer::MAX_RENDER_IMAGES;

/// Default deadline for one frame to enter the queue or leave the socket.
///
/// A frame that misses its deadline fails its request and closes the channel,
/// so a Computer that stops reading cannot grow the Space's memory or strand a
/// run. Test fixtures can shorten it on [`ComputerLinks`] via
/// `use_fast_timeouts_for_test`.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(10);

/// Default deadline for a Hosted screen-size request acknowledgement.
///
/// A timeout drops the request and cancels it on the Computer, and the caller
/// records nothing.
pub const SCREEN_GEOMETRY_TIMEOUT: Duration = Duration::from_secs(10);

/// Default deadline for a Computer to send its `Hello` greeting.
pub const COMPUTER_HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Default interval between background process-session sweeps.
pub const PROCESS_SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

#[cfg(feature = "test-support")]
static WRITER_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();
#[cfg(feature = "test-support")]
static WRITER_AFTER_FEED_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();
#[cfg(feature = "test-support")]
static WRITER_AFTER_FEED_STALLS: Mutex<Option<HashMap<Id, Duration>>> = Mutex::new(None);
#[cfg(feature = "test-support")]
static BIND_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause before the next Action is written.
#[cfg(feature = "test-support")]
pub(crate) fn pause_writer_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    WRITER_PAUSES.arm(computer)
}

/// Installs a pause after the sink buffers an Action but before its flush.
#[cfg(feature = "test-support")]
pub(crate) fn pause_writer_after_feed_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    WRITER_AFTER_FEED_PAUSES.arm(computer)
}

/// Installs a pause after a lazy runtime bound this Computer's channel and
/// before its caller re-checks the Run.
#[cfg(feature = "test-support")]
pub(crate) fn pause_after_bind_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    BIND_PAUSES.arm(computer)
}

/// Makes the writer block its thread after buffering an Action, for a
/// timeout-then-retry test that abort cannot interrupt.
#[cfg(feature = "test-support")]
pub(crate) fn stall_writer_after_feed_for_test(computer: Id, duration: Duration) {
    WRITER_AFTER_FEED_STALLS
        .lock()
        .expect("writer stall lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, duration);
}

/// Waits before one Action leaves the writer, when a test installed a pause.
#[cfg(feature = "test-support")]
pub(crate) async fn pause_writer(computer: Id) {
    WRITER_PAUSES.hit(&computer).await;
}

/// Waits after the sink accepts an Action but before it flushes.
#[cfg(feature = "test-support")]
pub(crate) async fn pause_writer_after_feed(computer: Id) {
    WRITER_AFTER_FEED_PAUSES.hit(&computer).await;
}

/// Waits after a lazy bind, when a test installed a pause.
#[cfg(feature = "test-support")]
pub(crate) async fn pause_after_bind(computer: Id) {
    BIND_PAUSES.hit(&computer).await;
}

/// Blocks this worker thread once the sink has buffered an Action.
#[cfg(feature = "test-support")]
pub(crate) async fn stall_writer_after_feed(computer: Id) {
    let duration = WRITER_AFTER_FEED_STALLS
        .lock()
        .expect("writer stall lock")
        .as_mut()
        .and_then(|stalls| stalls.remove(&computer));
    if let Some(duration) = duration {
        std::thread::sleep(duration);
    }
}

/// What a Computer's greeting said its machine can serve.
///
/// The Space records this from the channel handshake and keeps it for the
/// Computer: an offline machine must not offer a control its runtime refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessCapabilities {
    /// Whether the owner may grant folders and name a run's directory.
    pub grants: bool,
    /// Whether the owner may turn a Bot's full access on.
    pub full_access: bool,
    /// Whether the owner may name a run's working directory.
    pub supports_cwd: bool,
    /// The path language used by this Computer's folders and actions.
    pub path_style: neha::folder::PathStyle,
    /// Whether the machine sandboxes runs; a client shows a view of unknown
    /// access until the machine greets, so this is only read when known.
    pub sandboxed: bool,
}

impl AccessCapabilities {
    /// The capabilities a Computer that declared nothing had.
    pub const SUPPORTED: Self = Self {
        grants: true,
        full_access: true,
        supports_cwd: true,
        path_style: neha::folder::PathStyle::Posix,
        sandboxed: true,
    };

    /// What a Local Computer can serve until its handshake says otherwise.
    ///
    /// A Space restart forgets what a machine declared; until the daemon
    /// reconnects the machine is treated as serving none of it, so no recorded
    /// command widens access the Space cannot ask about.
    pub const UNSUPPORTED: Self = Self {
        grants: false,
        full_access: false,
        supports_cwd: false,
        path_style: neha::folder::PathStyle::Posix,
        // Unknown access is shown as `None`, not as this placeholder.
        sandboxed: true,
    };

    /// What a Local Computer can serve before its first handshake, with the
    /// path language its recorded Workspace spelling reveals.
    ///
    /// A Space restart forgets what the machine declared, but a Windows
    /// Workspace still names a Windows path: folder validation must accept its
    /// drive-letter paths while the daemon reconnects.
    #[must_use]
    pub fn unsupported_for_workspace(workspace: &str) -> Self {
        Self {
            path_style: workspace_path_style(workspace),
            ..Self::UNSUPPORTED
        }
    }
}

/// Returns the path language a Local Computer's Workspace spelling names.
///
/// Re-exported from [`neha::folder::workspace_path_style`] so folder checks,
/// Computer views, and Bot prompts share one rule.
pub use neha::folder::workspace_path_style;

/// What a request waits for.
#[derive(Debug)]
pub enum Answer {
    /// An action finished, with the picture its result carried, if any.
    ActionResult {
        /// What the action returned.
        result: ActionResult,
        /// The picture a screenshot result carried, if it carried one.
        picture: Option<PictureBytes>,
        /// The User's window preview, kept separate from Model pictures.
        ui_preview: Option<neha::computer::WindowPreview>,
    },
    /// An action finished with one or more pictures, as a document render does.
    DocumentResult {
        /// What the action returned.
        result: ActionResult,
        /// The bounded pictures the action rendered, in page order.
        pictures: Vec<PictureBytes>,
    },
    /// A File's bytes arrived.
    Bytes(Vec<u8>),
    /// The Computer refused the request.
    Failed(String),
    /// The Computer answered a Hosted screen-size request.
    ScreenGeometryApplied {
        /// Why it could not apply the size; absent on success.
        error: Option<String>,
    },
    /// The Computer answered a working-directory change request.
    WorkspaceUpdated {
        /// The canonical directory the Computer now serves; absent on failure.
        workspace: Option<String>,
        /// Why it could not change the directory; absent on success.
        error: Option<String>,
    },
    /// The Computer listed one MCP server's tools.
    McpTools {
        /// The tools listed; empty when the server reported an error.
        tools: Vec<McpToolInfo>,
        /// Why the server could not list its tools.
        error: Option<String>,
    },
    /// The Computer answered one Computer-local MCP tool call.
    McpResult {
        /// The bounded content blocks returned.
        content: Vec<McpResultBlock>,
        /// Whether the server reported a tool-level error.
        is_error: bool,
    },
    /// The Computer answered a Computer MCP configuration read or replacement.
    McpConfig {
        /// The effective configuration the Computer serves; empty when the
        /// configuration was refused.
        servers: Vec<ComputerMcpServerConfig>,
        /// Why the Computer refused to read or save the configuration.
        error: Option<String>,
    },
    /// The channel went away before it answered.
    Gone(String),
}

/// One content block a Computer-local MCP result carried to the Space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpResultBlock {
    /// A text block.
    Text(String),
    /// An inline picture, bounded by the shared picture limits.
    Picture(PictureBytes),
}

/// How an authorized request ended.
///
/// A frame that never entered the writer's queue cannot have run anything, so
/// the caller may bind a replacement channel and send the same request again.
/// A frame that entered the queue may still run on the Computer, so its
/// request is never sent twice.
#[derive(Debug)]
// The answer is matched immediately by the caller; boxing it would add an
// allocation to every channel round trip without reducing live state.
#[allow(clippy::large_enum_variant)]
pub(crate) enum RequestAttempt {
    /// The frame entered the writer's queue; the request ended with this.
    Answered(Answer),
    /// The channel closed before the frame entered the queue, so nothing ran.
    NotSentClosed,
}

/// Resolves one waiting request.
type Pending = oneshot::Sender<Answer>;

/// The version metadata one Computer declared in its Hello.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HelloMetadata {
    /// The daemon's application version, when it reported one.
    pub app_version: Option<String>,
    /// The build identifier the daemon was built with, when it has one.
    pub build_id: Option<String>,
    /// The platform triple the daemon runs on, when it reported one.
    pub target_triple: Option<String>,
    /// How the Computer says it can receive an update.
    pub update_capability: Option<ComputerUpdateCapability>,
    /// The newest channel version the Computer declared in its Hello, when it
    /// negotiated down for this Space.
    pub reported_channel_version: Option<u32>,
    /// Optional capability names the Computer declared in its Hello.
    pub capabilities: Vec<String>,
}

/// The update state one Local Computer's channel implies for its owner.
///
/// A working link is `UpdateAvailable` or `UpToDate`; a maintenance link or
/// a recorded refusal is `UpdateRequired`, and a Computer speaking a newer
/// channel than this Space is `SpaceOutdated`. This is computed only from
/// channel facts; who may see the details is the caller's decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputerUpdateInfo {
    /// What the Computer's update state is.
    pub status: ComputerUpdateStatus,
    /// The application version the Space wants the Computer to run, when an
    /// update is available or required.
    pub target_version: Option<String>,
    /// The build identifier the Space wants the Computer to run, when the
    /// update target names one.
    pub target_build_id: Option<String>,
    /// How the Computer can receive an update.
    pub capability: Option<ComputerUpdateCapability>,
    /// Capabilities the Computer's channel version does not carry.
    pub missing_capabilities: Vec<ComputerFeature>,
    /// The latest stage of the remote update the Computer is applying or last
    /// applied, when one is worth showing: in flight, or ended in a rollback
    /// or failure. A successful update leaves no trace here.
    pub progress: Option<ComputerUpdateProgress>,
}

/// Whether an update stage ends the Computer's report.
fn terminal_stage(stage: UpdateStage) -> bool {
    matches!(
        stage,
        UpdateStage::Succeeded | UpdateStage::RolledBack | UpdateStage::Failed
    )
}

/// One remote update the Space dispatched to a Local Computer, tracked across
/// its links until the Computer reports a terminal stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrackedUpdate {
    /// The request id the Computer reports progress under.
    pub request_id: String,
    /// The version the update installs.
    pub target_version: String,
    /// The build the update installs, when the release names one.
    pub target_build_id: Option<String>,
    /// When the Space dispatched the update.
    pub started_at: Instant,
    /// When the Computer last reported a new stage or progress value.
    pub last_progress_at: Instant,
    /// The latest stage the Computer reported; `Queued` until it answers.
    pub progress: ComputerUpdateProgress,
    /// Whether the daemon handed this update to the Desktop shell.
    pub desktop_app: bool,
    /// Whether the Space stopped waiting for the Desktop shell to report back.
    pub handed_off: bool,
}

impl TrackedUpdate {
    /// Whether the Computer has reported the update's outcome.
    pub(crate) fn is_settled(&self) -> bool {
        terminal_stage(self.progress.stage) || self.handed_off
    }
}

/// Settles one tracked update when its reporting deadline has passed.
fn settle_if_timed_out(tracked: &mut TrackedUpdate) -> bool {
    if tracked.is_settled() || tracked.last_progress_at.elapsed() < UPDATE_REPORT_TIMEOUT {
        return false;
    }
    let never_reported = tracked.progress.stage == UpdateStage::Queued;
    tracked.progress = ComputerUpdateProgress {
        stage: UpdateStage::Failed,
        progress_pct: None,
        message: Some(if never_reported {
            "the Computer did not acknowledge the update before the reporting deadline".to_owned()
        } else {
            "the Computer did not report the update outcome before the reporting deadline"
                .to_owned()
        }),
    };
    true
}

/// Why the Space could not send an update to a Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateDispatchRefusal {
    /// No working or maintenance channel is up.
    Offline,
    /// The channel speaks a protocol that cannot decode an update frame.
    DaemonTooOld,
    /// The frame was not an `ApplyUpdate`.
    NotAnUpdate,
    /// Another update is already in flight for this Computer.
    InFlight,
}

/// How long the Space waits without a new progress report before it records an
/// update as failed.
///
/// The daemon may spend ten minutes polling the manifest, ten minutes polling
/// the artifact, ten minutes waiting for idle, and fifteen minutes downloading
/// its body before it restarts and completes the handshake. Sixty minutes from
/// the last report covers that roughly 45-minute worst-case path with margin.
/// A temporary disconnect alone never settles an update: only this reporting
/// deadline does.
pub(crate) const UPDATE_REPORT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// The structured refusal recorded for a Computer that could not connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputerRejection {
    /// Why the Computer was refused: `UpdateRequired` or `SpaceOutdated`.
    pub status: ComputerUpdateStatus,
    /// The channel version its refused Hello spoke.
    pub channel_version: u32,
    /// The application version its refused Hello reported, when it did.
    pub app_version: Option<String>,
    /// The build identifier its refused Hello reported, when it did.
    pub build_id: Option<String>,
    /// How the Computer said it could receive an update.
    pub update_capability: Option<ComputerUpdateCapability>,
}

/// One Local Computer's permanent `update_only` maintenance channel.
///
/// It is not a [`ComputerLink`]: no action, file request, or Run can reach a
/// Computer through it. The Space sends heartbeats and (in later releases)
/// update frames on it, and the Computer answers pings.
pub struct MaintenanceLink {
    /// The Computer this maintenance channel serves.
    computer: Id,
    /// The channel version this Computer negotiated in its Hello.
    version: u32,
    /// The version metadata its Hello declared.
    metadata: HelloMetadata,
    /// Recognized optional capabilities negotiated for this channel.
    capabilities: ChannelCapabilities,
    /// The writer half for update frames the Space sends on this channel.
    frames: mpsc::Sender<HostFrame>,
    /// Set once this maintenance channel is closing.
    closed: AtomicBool,
    /// Tells the maintenance loop to stop reading.
    closer: watch::Sender<bool>,
    /// Set to `false` while the maintenance socket loop owns the sink, and
    /// back to `true` once the sink is dropped.
    writer_stopped: watch::Sender<bool>,
}

impl MaintenanceLink {
    fn new(
        computer: Id,
        version: u32,
        metadata: HelloMetadata,
        frames: mpsc::Sender<HostFrame>,
    ) -> Self {
        let (closer, _) = watch::channel(false);
        let (writer_stopped, _) = watch::channel(true);
        let capabilities = ChannelCapabilities::from_negotiated(version, &metadata.capabilities);
        Self {
            computer,
            version,
            metadata,
            capabilities,
            frames,
            closed: AtomicBool::new(false),
            closer,
            writer_stopped,
        }
    }

    /// Returns the Computer this maintenance channel serves.
    #[must_use]
    pub fn computer(&self) -> Id {
        self.computer
    }

    /// Returns the channel version this Computer negotiated in its Hello.
    #[must_use]
    pub fn channel_version(&self) -> u32 {
        self.version
    }

    /// Returns whether this maintenance channel supports one named capability.
    #[must_use]
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.supports(capability)
    }

    /// Returns the recognized optional capabilities negotiated for this channel.
    #[must_use]
    pub fn capabilities(&self) -> &ChannelCapabilities {
        &self.capabilities
    }

    /// Returns the application version this Computer reported, when it did.
    #[must_use]
    pub fn app_version(&self) -> Option<&str> {
        self.metadata.app_version.as_deref()
    }

    /// Returns the build identifier this Computer reported, when it has one.
    #[must_use]
    pub fn build_id(&self) -> Option<&str> {
        self.metadata.build_id.as_deref()
    }

    /// Returns the platform triple this Computer reported, when it did.
    #[must_use]
    pub fn target_triple(&self) -> Option<&str> {
        self.metadata.target_triple.as_deref()
    }

    /// Returns how this Computer said it could receive an update.
    #[must_use]
    pub fn update_capability(&self) -> Option<ComputerUpdateCapability> {
        self.metadata.update_capability.clone()
    }

    /// Returns whether this maintenance channel is closing.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Returns a receiver that turns `true` once the channel is closing.
    #[must_use]
    pub fn closed_signal(&self) -> watch::Receiver<bool> {
        self.closer.subscribe()
    }

    /// Returns a signal that turns `true` once no frame can be sent on this
    /// maintenance channel.
    #[must_use]
    pub fn writer_stopped_signal(&self) -> watch::Receiver<bool> {
        self.writer_stopped.subscribe()
    }

    /// Returns whether the maintenance socket loop has already dropped the sink.
    #[must_use]
    pub fn is_writer_stopped(&self) -> bool {
        *self.writer_stopped.borrow()
    }

    /// Records that the maintenance socket loop now owns the sink.
    pub fn mark_writer_running(&self) {
        let _ = self.writer_stopped.send_replace(false);
    }

    /// Records that the maintenance socket loop has dropped the sink.
    pub fn mark_writer_stopped(&self) {
        let _ = self.writer_stopped.send_replace(true);
    }

    /// Queues one frame for the Computer, or refuses when the channel closes.
    pub(crate) fn notify(&self, frame: HostFrame) -> bool {
        !self.is_closed() && self.frames.try_send(frame).is_ok()
    }

    /// Closes the maintenance channel and wakes its loop to stop reading.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.closer.send_replace(true);
    }
}

/// The Space's own target version and build identifier.
fn space_target() -> (String, Option<String>) {
    (
        neha::build_info::APP_VERSION.to_owned(),
        neha::build_info::build_id().map(str::to_owned),
    )
}

/// Chooses the update capability a Computer has, defaulting to a legacy
/// daemon that has not declared one or lacks the remote update capability.
fn update_capability(
    capabilities: &ChannelCapabilities,
    reported: Option<ComputerUpdateCapability>,
) -> ComputerUpdateCapability {
    if !capabilities.supports(REMOTE_UPDATE_CAPABILITY) {
        ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::LegacyDaemon,
        }
    } else {
        reported.unwrap_or(ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::LegacyDaemon,
        })
    }
}

/// Computes the update state of an online working link from its greeting.
fn full_update_info(
    metadata: &HelloMetadata,
    version: u32,
    capabilities: &ChannelCapabilities,
) -> ComputerUpdateInfo {
    let missing_capabilities = capabilities.missing_features();
    let reported_channel = metadata.reported_channel_version.unwrap_or(version);
    let relation = classify_computer_build(
        reported_channel,
        metadata.app_version.as_deref(),
        metadata.build_id.as_deref(),
        CHANNEL_VERSION,
        neha::build_info::APP_VERSION,
        neha::build_info::build_id(),
        capabilities.has_missing_known(),
    );
    let needs_update = relation.needs_update();
    let (target_version, target_build_id) = space_target();
    ComputerUpdateInfo {
        status: if needs_update {
            ComputerUpdateStatus::UpdateAvailable
        } else {
            ComputerUpdateStatus::UpToDate
        },
        target_version: needs_update.then_some(target_version),
        target_build_id: needs_update.then_some(target_build_id).flatten(),
        capability: Some(update_capability(
            capabilities,
            metadata.update_capability.clone(),
        )),
        missing_capabilities,
        progress: None,
    }
}

/// Computes the blocked-on-update state of a maintenance link or refusal.
fn update_required_info(
    metadata: &HelloMetadata,
    capabilities: &ChannelCapabilities,
) -> ComputerUpdateInfo {
    let (target_version, target_build_id) = space_target();
    ComputerUpdateInfo {
        status: ComputerUpdateStatus::UpdateRequired,
        target_version: Some(target_version),
        target_build_id,
        capability: Some(update_capability(
            capabilities,
            metadata.update_capability.clone(),
        )),
        missing_capabilities: capabilities.missing_features(),
        progress: None,
    }
}

/// Computes the update state a recorded handshake refusal implies.
fn rejection_update_info(rejection: &ComputerRejection) -> ComputerUpdateInfo {
    match rejection.status {
        ComputerUpdateStatus::UpdateRequired => {
            let capabilities = ChannelCapabilities::from_negotiated(rejection.channel_version, &[]);
            update_required_info(
                &HelloMetadata {
                    app_version: rejection.app_version.clone(),
                    build_id: rejection.build_id.clone(),
                    target_triple: None,
                    update_capability: rejection.update_capability.clone(),
                    reported_channel_version: Some(rejection.channel_version),
                    capabilities: Vec::new(),
                },
                &capabilities,
            )
        }
        // A Computer newer than this Space cannot be updated by updating it:
        // the Space itself must move first.
        status => ComputerUpdateInfo {
            status,
            target_version: None,
            target_build_id: None,
            capability: None,
            missing_capabilities: Vec::new(),
            progress: None,
        },
    }
}

/// The most application identities one Bot's live handle cache keeps.
const MAX_APP_IDENTITIES: usize = 128;
/// The most window titles one Bot's live handle cache keeps.
const MAX_APP_WINDOWS: usize = 128;
/// The most observations one Bot's live handle cache keeps.
const MAX_APP_OBSERVATIONS: usize = 32;

/// One application's display-safe identity from the live handle cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AppIdentityMeta {
    canonical_app_id: String,
    app_name: String,
    bundle_id: Option<String>,
}

/// One window's application reference and title from the live handle cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WindowMeta {
    app_ref: String,
    title: String,
}

/// One observation's application reference and window from the live handle
/// cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservationMeta {
    app_ref: String,
    window: Option<String>,
}

/// One observation resolved to its application identity and named window.
struct ResolvedObservation<'a> {
    identity: &'a AppIdentityMeta,
    window: Option<(&'a str, Option<&'a str>)>,
}

/// A bounded table that evicts its oldest inserted key past its capacity.
#[derive(Debug)]
struct BoundedMap<V> {
    capacity: usize,
    entries: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V> BoundedMap<V> {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, key: String, value: V) {
        if self.entries.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.entries.get_mut(key)
    }

    fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&String, &mut V) -> bool,
    {
        self.entries.retain(|k, v| keep(k, v));
        self.order.retain(|k| self.entries.contains_key(k));
    }
}

/// One Bot's live application handle metadata on one Computer connection.
#[derive(Debug)]
struct BotAppMetadata {
    apps: BoundedMap<AppIdentityMeta>,
    windows: BoundedMap<WindowMeta>,
    observations: BoundedMap<ObservationMeta>,
}

impl BotAppMetadata {
    fn new() -> Self {
        Self {
            apps: BoundedMap::new(MAX_APP_IDENTITIES),
            windows: BoundedMap::new(MAX_APP_WINDOWS),
            observations: BoundedMap::new(MAX_APP_OBSERVATIONS),
        }
    }

    /// Resolves one observation to its application identity and named window.
    ///
    /// The legacy driver names no application handle; its window still names
    /// the application the window list reported.
    fn resolve_observation_ref(&self, observation: &str) -> Option<ResolvedObservation<'_>> {
        let observed = self.observations.get(observation)?;
        if let Some(identity) = self.apps.get(&observed.app_ref) {
            let window = match observed.window.as_deref() {
                Some(window) => {
                    let meta = self.windows.get(window);
                    if meta.is_some_and(|meta| meta.app_ref != observed.app_ref) {
                        return None;
                    }
                    let title = meta
                        .map(|meta| meta.title.as_str())
                        .filter(|title| !title.trim().is_empty());
                    Some((window, title))
                }
                None => None,
            };
            return Some(ResolvedObservation { identity, window });
        }
        let window = observed.window.as_deref()?;
        let meta = self.windows.get(window)?;
        let identity = self.apps.get(&meta.app_ref)?;
        let title = (!meta.title.trim().is_empty()).then_some(meta.title.as_str());
        Some(ResolvedObservation {
            identity,
            window: Some((window, title)),
        })
    }
}

/// Live application handle metadata for every Bot on one Computer connection.
///
/// The cache lives on the channel, so a replaced or dropped connection starts
/// empty and a handle one connection issued never resolves against another.
#[derive(Default)]
struct AppHandleCache {
    bots: HashMap<Id, BotAppMetadata>,
}

impl AppHandleCache {
    fn bot(&self, bot: Id) -> Option<&BotAppMetadata> {
        self.bots.get(&bot)
    }

    fn bot_mut(&mut self, bot: Id) -> &mut BotAppMetadata {
        self.bots.entry(bot).or_insert_with(BotAppMetadata::new)
    }
}

/// Returns one non-empty trimmed string field of a JSON record.
fn json_text(record: &serde_json::Value, key: &str) -> Option<String> {
    let text = record.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// One parsed `app_observe` header line.
#[derive(Debug, PartialEq, Eq)]
struct AppObserveHeader {
    app_ref: String,
    app_name: Option<String>,
    window: Option<String>,
    observation: String,
}

/// Parses the first line of an `app_observe` result.
///
/// The current daemon writes `app: app-1 (Notes)  window: w1  snapshot: obs-1`;
/// an older daemon omits the parenthesized name, and the legacy driver writes
/// the application's name or `legacy` in place of a handle.
fn parse_app_observe_header(output: &str) -> Option<AppObserveHeader> {
    let line = output.lines().next()?.trim_end_matches('\r');
    let rest = line.strip_prefix("app: ")?;
    let (app_segment, rest) = rest.split_once("  window: ")?;
    let (window_segment, observation) = rest.split_once("  snapshot: ")?;
    let observation = observation.trim();
    if observation.is_empty() {
        return None;
    }
    let app_segment = app_segment.trim();
    let (app_ref, app_name) = match app_segment.split_once(" (") {
        Some((reference, name)) if name.ends_with(')') => {
            let name = name[..name.len() - 1].trim();
            (
                reference.trim(),
                (!name.is_empty()).then(|| name.to_owned()),
            )
        }
        _ => (app_segment, None),
    };
    if app_ref.is_empty() {
        return None;
    }
    let window_segment = window_segment.trim();
    let window = (!window_segment.is_empty() && window_segment != "application-wide")
        .then(|| window_segment.to_owned());
    Some(AppObserveHeader {
        app_ref: app_ref.to_owned(),
        app_name,
        window,
        observation: observation.to_owned(),
    })
}

/// Returns the `obs-N` token of an `@obs-N:e...` element reference.
fn observation_ref(target: &str) -> Option<&str> {
    let rest = target.strip_prefix('@')?;
    let (observation, element) = rest.split_once(':')?;
    (observation.starts_with("obs-") && !element.is_empty()).then_some(observation)
}

/// Every resolved application reference in one app tool call.
#[derive(Default)]
struct ResolvedReferences {
    identity: Option<(String, String)>,
    windows: Vec<(String, Option<String>)>,
}

impl ResolvedReferences {
    /// Adds one resolved reference, refusing one to another application.
    fn push(
        &mut self,
        identity: &AppIdentityMeta,
        window: Option<(&str, Option<&str>)>,
    ) -> Option<()> {
        match &self.identity {
            Some((canonical, _)) if canonical != &identity.canonical_app_id => return None,
            Some(_) => {}
            None => {
                self.identity =
                    Some((identity.canonical_app_id.clone(), identity.app_name.clone()));
            }
        }
        if let Some((window, title)) = window {
            self.windows
                .push((window.to_owned(), title.map(ToOwned::to_owned)));
        }
        Some(())
    }

    /// Returns the one window title the references agree on, when any.
    fn window_title(&self) -> Option<String> {
        let (first_window, first_title) = self.windows.first()?;
        if self
            .windows
            .iter()
            .all(|(window, _)| window == first_window)
        {
            return first_title.clone();
        }
        // A batch spanning several windows of one application shows a title
        // only when every window reports the same non-empty title.
        let title = first_title.as_deref().filter(|title| !title.is_empty())?;
        self.windows
            .iter()
            .all(|(_, other)| other.as_deref() == Some(title))
            .then(|| title.to_owned())
    }

    fn into_target(self) -> Option<ResolvedAppTarget> {
        let window_title = self.window_title();
        let (canonical_app_id, app_name) = self.identity?;
        Some(ResolvedAppTarget {
            canonical_app_id,
            app_name,
            window_title,
            has_activate: false,
        })
    }
}

/// Resolves the target of one app tool call from the live handle cache.
///
/// A call can name its application and window directly and can also name
/// observation targets from several applications in one `app_act` batch. It
/// resolves only when every reference resolves to the same application;
/// otherwise `None` lets callers fall back to a handle-free label instead of
/// naming one application for work on another.
fn resolve_app_arguments(
    meta: &BotAppMetadata,
    arguments: &serde_json::Value,
) -> Option<ResolvedAppTarget> {
    let mut references = ResolvedReferences::default();
    if let Some(app) = arguments
        .get("app")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|app| !app.is_empty())
    {
        let identity = meta.apps.get(app)?;
        references.push(identity, None)?;
    }
    if let Some(window) = arguments
        .get("window")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|window| !window.is_empty())
    {
        let meta_window = meta.windows.get(window)?;
        let identity = meta.apps.get(&meta_window.app_ref)?;
        let title = (!meta_window.title.trim().is_empty()).then_some(meta_window.title.as_str());
        references.push(identity, Some((window, title)))?;
    }
    // Legacy app commands name one observation ref at the top level, while
    // the normalized app_act batch nests the same ref under `actions`. Both
    // forms resolve through the observation cache; a non-ref target keeps the
    // previous app/window-only behavior.
    if let Some(target) = arguments
        .get("target")
        .and_then(serde_json::Value::as_str)
        .filter(|target| target.starts_with('@'))
    {
        let observation = observation_ref(target)?;
        let resolved = meta.resolve_observation_ref(observation)?;
        references.push(resolved.identity, resolved.window)?;
    }
    if let Some(actions) = arguments
        .get("actions")
        .and_then(serde_json::Value::as_array)
    {
        for action in actions {
            let Some(target) = action.get("target") else {
                continue;
            };
            if target.is_null() {
                continue;
            }
            let observation = observation_ref(target.as_str()?)?;
            let resolved = meta.resolve_observation_ref(observation)?;
            references.push(resolved.identity, resolved.window)?;
        }
    }
    references.into_target()
}

/// One Computer's control channel.
pub struct ComputerLink {
    /// The Computer this channel serves.
    pub computer: Id,
    /// The channel version this Computer negotiated in its Hello.
    ///
    /// A run uses it to refuse an action that needs a credential the
    /// Computer's protocol cannot deliver, before the Vault use is recorded.
    version: u32,
    /// The path language this Computer declared in its Hello.
    path_style: neha::folder::PathStyle,
    /// The connection generation this channel was greeted under, when its
    /// daemon named one.
    ///
    /// A session's answers belong to the connection that carried the request.
    /// The Space registers them under that generation, so one that arrives
    /// after a replacement registers nothing under the new connection.
    connection: Option<String>,
    /// The working directory the Computer reported in its latest greeting.
    ///
    /// A Local Computer owns its directory on the machine, so the record may
    /// lag behind the machine's own pairing table. An online Computer's
    /// greeting is the freshest fact the Space holds.
    reported_workspace: Mutex<Option<String>>,
    /// Screen observations belong to this connection. A replaced channel can
    /// only update its own observations.
    screen: Mutex<ScreenDeclaration>,
    /// Live application handle metadata reported by this connection, per Bot.
    ///
    /// Handles (`app-1`, window ids, `obs-1`) are only meaningful on the
    /// connection that issued them, so the cache clears with the link.
    app_metadata: Mutex<AppHandleCache>,
    local_viewers: AtomicU32,
    /// The writer half of the Computer's WebSocket.
    frames: mpsc::Sender<HostFrame>,
    /// The requests whose answers are still owed, by Space-assigned id.
    pending: Mutex<HashMap<u64, Pending>>,
    /// Set once the channel is closing; no new request may then enter.
    closed: AtomicBool,
    /// Tells the connection handler that the channel is going away.
    closer: watch::Sender<bool>,
    /// Set once the writer has stopped dispatching frames.
    writer_stopped: watch::Sender<bool>,
    /// The writer's abort handle; the socket handler owns its join.
    writer_abort: Mutex<Option<tokio::task::AbortHandle>>,
    /// The Computer-local MCP servers its greeting reported, by name,
    /// state, and known tool count (never commands or credentials).
    mcp_servers: Mutex<Vec<McpServerInfo>>,
    /// Why the Computer's local `mcp.json` was refused, when the greeting
    /// reported the configuration unusable.
    mcp_error: Mutex<Option<String>>,
    /// The managed office Python interpreter the latest greeting reported.
    ///
    /// Only a Local Computer's greeting sets one; a non-Local greeting, an
    /// older greeting without the field, and disconnecting clear it.
    office_python: Mutex<Option<String>>,
    /// Tools last listed for each configured Computer MCP server. A cached
    /// list serves discovery without starting a cold server; an explicit
    /// on-demand load still asks the Computer when no list is cached.
    mcp_tools: Mutex<HashMap<String, Vec<McpToolInfo>>>,
    /// When automatic discovery last failed for one server.
    mcp_failed_at: Mutex<HashMap<String, std::time::Instant>>,
    /// The single in-flight `McpList` per configured server, with its shared
    /// completion broadcast. A server's cold start is never duplicated or
    /// cancelled by a caller's short discovery wait.
    mcp_lists: Mutex<McpListFlights>,
    /// Greeting epoch; late answers from an older greeting never write caches,
    /// cooldowns, or snapshot state into the current one.
    mcp_epoch: AtomicU64,
    /// The Space-wide request id source for background MCP list requests.
    next_id: Arc<AtomicU64>,
    /// Shared per-Space frame send timeout (in milliseconds).
    frame_timeout_ms: Arc<AtomicU64>,
    /// The version metadata this Computer's Hello declared.
    metadata: HelloMetadata,
    /// Recognized optional capabilities negotiated for this channel.
    capabilities: ChannelCapabilities,
    /// Signals the socket read loop to send an immediate heartbeat probe after
    /// an in-flight request timed out, so half-open connections close promptly.
    liveness_probe: tokio::sync::Notify,
}

/// The screen capabilities this machine declared in its current greeting.
#[derive(Clone, Debug, Default)]
pub struct ScreenDeclaration {
    /// An omitted field leaves the deployment's screen default in effect.
    pub available: Option<bool>,
    /// Explicit opt-in to Local viewer sessions.
    pub local_viewing: bool,
    /// Explicit opt-in to verified viewer input on the shared desktop.
    pub local_control: bool,
    /// Explicit opt-in to the Local app command family.
    pub apps: bool,
    /// Whether the machine actually has an application-control driver
    /// (`dsh-cua` or `agent-desktop`), from the greeting's driver.
    pub has_app_driver: bool,
    /// Whether the daemon accepts a text input event.
    pub supports_text_input: bool,
    /// Whether the daemon accepts the horizontal axis of a wheel event.
    pub supports_horizontal_wheel: bool,
    /// Whether the daemon accepts an app scroll that targets an element or
    /// window instead of numeric coordinates.
    pub supports_app_scroll_target: bool,
    /// The operating system the daemon runs on, when it declared one.
    pub os: Option<PlatformOs>,
    /// Latest complete observation from the backend.
    pub permissions: Vec<neha_computer::channel::PlatformPermission>,
}

impl ScreenDeclaration {
    /// Returns whether one operating-system permission is granted.
    ///
    /// `accessibility` accepts the Linux `atspi` spelling as well, matching
    /// how the daemon reports the same grant on both platforms.
    fn permission_granted(&self, kind: &str) -> bool {
        self.permissions.iter().any(|permission| {
            (permission.kind == kind || (kind == "accessibility" && permission.kind == "atspi"))
                && permission.state == "granted"
        })
    }

    fn requires_macos_permissions(&self) -> bool {
        self.permissions
            .iter()
            .any(|p| p.kind == "screen_recording")
    }

    fn restrict_control(&mut self, macos: bool) {
        if macos {
            self.local_control &= ["screen_recording", "accessibility"].iter().all(|kind| {
                self.permissions
                    .iter()
                    .filter(|p| &p.kind == kind)
                    .map(|p| p.state.as_str())
                    .eq(["granted"])
            });
        }
    }
}

/// One picture a Computer sent back for an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureBytes {
    /// The media type, such as `image/jpeg`.
    pub media_type: String,
    /// The picture's bytes.
    pub bytes: Vec<u8>,
    /// The picture's width.
    pub width: u32,
    /// The picture's height.
    pub height: u32,
    /// The display width the picture was scaled from.
    pub display_width: u32,
    /// The display height the picture was scaled from.
    pub display_height: u32,
}

impl PictureBytes {
    /// The picture as the loop reads it, when its media type is one this build
    /// makes and its bytes decode as a bounded JPEG.
    ///
    /// The bytes are decoded in full to refuse malformed or oversized JPEGs,
    /// which is CPU-bound; async callers run this on `spawn_blocking`.
    pub fn into_picture(self) -> Option<neha_computer::Picture> {
        neha_computer::picture::from_encoded(
            &self.media_type,
            self.bytes,
            self.width,
            self.height,
            self.display_width,
            self.display_height,
        )
    }
}

impl ComputerLink {
    /// Builds a link over a frame writer.
    #[allow(clippy::too_many_arguments)]
    fn new(
        computer: Id,
        version: u32,
        path_style: neha::folder::PathStyle,
        connection: Option<String>,
        frames: mpsc::Sender<HostFrame>,
        mut screen: ScreenDeclaration,
        next_id: Arc<AtomicU64>,
        frame_timeout_ms: Arc<AtomicU64>,
        metadata: HelloMetadata,
    ) -> Self {
        screen.restrict_control(screen.requires_macos_permissions());
        let (closer, _) = watch::channel(false);
        let (writer_stopped, _) = watch::channel(false);
        let capabilities = ChannelCapabilities::from_negotiated(version, &metadata.capabilities);

        Self {
            computer,
            version,
            path_style,
            connection,
            reported_workspace: Mutex::new(None),
            screen: Mutex::new(screen),
            app_metadata: Mutex::new(AppHandleCache::default()),
            local_viewers: AtomicU32::new(0),
            frames,
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            closer,
            writer_stopped,
            writer_abort: Mutex::new(None),
            mcp_servers: Mutex::new(Vec::new()),
            mcp_error: Mutex::new(None),
            office_python: Mutex::new(None),
            mcp_tools: Mutex::new(HashMap::new()),
            mcp_failed_at: Mutex::new(HashMap::new()),
            mcp_lists: Mutex::new(McpListFlights::default()),
            mcp_epoch: AtomicU64::new(0),
            next_id,
            frame_timeout_ms,
            metadata,
            capabilities,
            liveness_probe: tokio::sync::Notify::new(),
        }
    }

    /// Requests an immediate heartbeat probe on this channel's socket loop.
    ///
    /// Called when an in-flight request times out so a half-open connection is
    /// detected and closed within a few seconds instead of stalling later
    /// actions until the full idle window expires.
    pub fn request_liveness_probe(&self) {
        if !self.is_closed() {
            self.liveness_probe.notify_one();
        }
    }

    /// Waits for a caller to request an immediate liveness probe.
    pub async fn liveness_probe_notified(&self) {
        self.liveness_probe.notified().await;
    }

    /// Returns this Space's current frame-send timeout.
    #[must_use]
    pub fn frame_timeout(&self) -> Duration {
        Duration::from_millis(self.frame_timeout_ms.load(Ordering::Relaxed))
    }

    /// Records the Computer-local MCP servers one greeting reported.
    pub fn set_mcp_servers(&self, servers: Vec<McpServerInfo>) {
        // A new greeting may follow a reconnect or an `mcp.json` change: keep
        // only cached lists the greeting still reports as running with the
        // same tool count, let fixed configurations retry at once, and
        // invalidate every in-flight list answer from the previous greeting.
        let mut flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        self.mcp_epoch.fetch_add(1, Ordering::SeqCst);
        flights.clear();
        self.mcp_tools
            .lock()
            .expect("computer mcp tools lock")
            .retain(|name, tools| {
                servers.iter().any(|entry| {
                    &entry.name == name
                        && entry.state == McpServerState::Running
                        && entry.tool_count == Some(u32::try_from(tools.len()).unwrap_or(u32::MAX))
                })
            });
        self.mcp_failed_at
            .lock()
            .expect("computer mcp failure lock")
            .clear();
        *self.mcp_servers.lock().expect("computer mcp lock") = servers;
    }

    /// Records the working directory the Computer reported in its greeting.
    ///
    /// An empty path names no directory: a Computer that has not opened its
    /// Workspace yet reports none, and the Space keeps showing the record.
    pub fn set_reported_workspace(&self, workspace: Option<String>) {
        let mut reported = self
            .reported_workspace
            .lock()
            .expect("computer workspace lock");
        *reported = workspace.filter(|directory| !directory.trim().is_empty());
    }

    /// The working directory this channel's Computer last reported.
    #[must_use]
    pub fn reported_workspace(&self) -> Option<String> {
        self.reported_workspace
            .lock()
            .expect("computer workspace lock")
            .clone()
    }

    /// The Computer-local MCP servers this channel reported.
    #[must_use]
    pub fn mcp_servers(&self) -> Vec<McpServerInfo> {
        self.mcp_servers.lock().expect("computer mcp lock").clone()
    }

    /// Records why the Computer's `mcp.json` was refused, when it was.
    pub fn set_mcp_error(&self, error: Option<String>) {
        if error.is_some() {
            let mut flights = self.mcp_lists.lock().expect("computer mcp lists lock");
            self.mcp_epoch.fetch_add(1, Ordering::SeqCst);
            flights.clear();
            self.mcp_tools
                .lock()
                .expect("computer mcp tools lock")
                .clear();
            self.mcp_failed_at
                .lock()
                .expect("computer mcp failure lock")
                .clear();
        }
        *self.mcp_error.lock().expect("computer mcp error lock") = error;
    }

    /// The configuration error this Computer's last greeting reported.
    #[must_use]
    pub fn mcp_error(&self) -> Option<String> {
        self.mcp_error
            .lock()
            .expect("computer mcp error lock")
            .clone()
    }

    /// Records the managed office Python interpreter one greeting reported.
    ///
    /// A path outside the Host's bounds is dropped, and `None` clears any
    /// value an earlier greeting on this channel recorded.
    pub fn set_office_python(&self, path: Option<String>) {
        *self
            .office_python
            .lock()
            .expect("computer office python lock") = path.filter(|path| valid_office_python(path));
    }

    /// The managed office Python interpreter this channel's Computer reported.
    #[must_use]
    pub fn office_python(&self) -> Option<String> {
        self.office_python
            .lock()
            .expect("computer office python lock")
            .as_deref()
            .filter(|path| valid_office_python(path))
            .map(ToOwned::to_owned)
    }

    /// Returns the tools last listed for one configured server.
    #[must_use]
    pub fn mcp_cached_tools(&self, server: &str) -> Option<Vec<McpToolInfo>> {
        self.mcp_tools
            .lock()
            .expect("computer mcp tools lock")
            .get(server)
            .cloned()
    }

    /// Returns whether automatic discovery should skip one server after a
    /// recent failure.
    #[must_use]
    pub fn mcp_discovery_in_cooldown(&self, server: &str) -> bool {
        self.mcp_failed_at
            .lock()
            .expect("computer mcp failure lock")
            .get(server)
            .is_some_and(|at| at.elapsed() < MCP_DISCOVERY_FAILURE_COOLDOWN)
    }

    /// Records one successful tool-list answer for a server.
    pub fn mcp_note_tools(&self, server: &str, tools: &[McpToolInfo]) {
        let epoch = self.mcp_epoch.load(Ordering::SeqCst);
        self.mcp_note_tools_at_epoch(server, tools, epoch);
    }

    fn mcp_note_tools_at_epoch(&self, server: &str, tools: &[McpToolInfo], epoch: u64) {
        let _flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        if self.mcp_epoch.load(Ordering::SeqCst) != epoch
            || !self
                .mcp_servers
                .lock()
                .expect("computer mcp lock")
                .iter()
                .any(|entry| entry.name == server)
        {
            return;
        }
        self.mcp_tools
            .lock()
            .expect("computer mcp tools lock")
            .insert(server.to_owned(), tools.to_vec());
        self.mcp_failed_at
            .lock()
            .expect("computer mcp failure lock")
            .remove(server);
    }

    /// Records one failed automatic discovery for a server.
    pub fn mcp_note_discovery_failure(&self, server: &str) {
        let epoch = self.mcp_epoch.load(Ordering::SeqCst);
        self.mcp_note_discovery_failure_at_epoch(server, epoch, None);
    }

    fn mcp_note_discovery_failure_at_epoch(
        &self,
        server: &str,
        epoch: u64,
        flight_id: Option<u64>,
    ) {
        let flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        if self.mcp_epoch.load(Ordering::SeqCst) != epoch
            || flights.is_superseded(server, flight_id)
            || !self
                .mcp_servers
                .lock()
                .expect("computer mcp lock")
                .iter()
                .any(|entry| entry.name == server)
        {
            return;
        }
        self.mcp_failed_at
            .lock()
            .expect("computer mcp failure lock")
            .insert(server.to_owned(), std::time::Instant::now());
    }

    /// Sends one configured Computer-local MCP server's list request.
    async fn mcp_list_request(&self, id: u64, server: &str, epoch: u64, refresh: bool) -> Answer {
        let mut guard = McpSnapshotGuard {
            link: self,
            server,
            done: false,
            epoch,
            flight_id: Some(id),
        };
        let answer = self
            .request(
                id,
                HostFrame::McpList {
                    id,
                    server: server.to_owned(),
                    refresh,
                },
            )
            .await;
        self.note_mcp_tools(server, &answer, epoch, Some(id));
        guard.done = true;
        answer
    }

    /// Returns the single in-flight tool-list task for one server, starting
    /// it with the full cold-start budget when none runs.
    ///
    /// The task owns the underlying RPC and broadcasts its terminal result.
    /// Callers await only this receiver; dropping a short discovery wait
    /// never drops or cancels the task.
    fn mcp_list_flight(self: &Arc<Self>, server: &str) -> McpListFlight {
        self.mcp_list_flight_with_cache(server, true)
    }

    fn mcp_list_flight_with_cache(
        self: &Arc<Self>,
        server: &str,
        use_cache: bool,
    ) -> McpListFlight {
        let mut flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        if let Some(existing) = flights.active.get(server)
            && existing.receiver.borrow().is_none()
            && (use_cache || existing.live)
        {
            return existing.receiver.clone();
        }
        // The task writes the cache before it removes the flight, so a
        // caller that entered during that window must take the completed
        // result instead of starting a second cold start.
        if use_cache && let Some(tools) = self.mcp_cached_tools(server) {
            let (_sender, receiver) = watch::channel(Some(Ok(tools)));
            return receiver;
        }
        let (sender, receiver) = watch::channel(None);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let epoch = self.mcp_epoch.load(Ordering::SeqCst);
        let live = !use_cache;
        flights.latest_id.insert(server.to_owned(), id);
        flights.active.insert(
            server.to_owned(),
            McpListFlightEntry {
                receiver: receiver.clone(),
                live,
                flight_id: id,
            },
        );
        let link = Arc::clone(self);
        let server_name = server.to_owned();
        let flight_guard = McpListFlightGuard {
            link: Arc::clone(&link),
            server: server_name.clone(),
            epoch,
            flight_id: id,
        };
        tokio::spawn(async move {
            let flight_guard = flight_guard;
            let outcome = tokio::time::timeout(
                neha::computer::COMPUTER_MCP_STARTUP_BUDGET,
                link.mcp_list_request(id, &server_name, epoch, live),
            )
            .await;
            let result = match outcome {
                Ok(answer) => mcp_list_result(answer),
                Err(_) => {
                    // The guard marked the server failed when the full
                    // budget expired; record its cooldown and end the task.
                    link.mcp_note_discovery_failure_at_epoch(&server_name, epoch, Some(id));
                    Err("the Computer MCP server did not start in time".to_owned())
                }
            };
            // Remove the flight entry *before* waking waiters so an immediate
            // follow-up live test never observes this completed receiver.
            drop(flight_guard);
            let _ = sender.send(Some(result));
        });
        receiver
    }

    /// Waits for one configured server's single in-flight tool-list task.
    pub(crate) async fn mcp_list_shared(self: &Arc<Self>, server: &str) -> McpListResult {
        if let Some(tools) = self.mcp_cached_tools(server) {
            return Ok(tools);
        }
        let mut flight = self.mcp_list_flight(server);
        loop {
            if let Some(result) = flight.borrow_and_update().clone() {
                return result;
            }
            if flight.changed().await.is_err() {
                return Err("the Computer MCP list task ended unexpectedly".to_owned());
            }
        }
    }

    /// Lists one configured server live over the Computer channel without
    /// returning a cached tool list, coalescing only with an in-flight live
    /// list request for the same server.
    pub(crate) async fn mcp_list_live(self: &Arc<Self>, server: &str) -> McpListResult {
        let mut flight = self.mcp_list_flight_with_cache(server, false);
        loop {
            if let Some(result) = flight.borrow_and_update().clone() {
                return result;
            }
            if flight.changed().await.is_err() {
                return Err("the Computer MCP list task ended unexpectedly".to_owned());
            }
        }
    }

    /// Calls one tool of a configured Computer-local MCP server.
    pub async fn mcp_call(
        &self,
        id: u64,
        bot: Id,
        server: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Answer {
        let epoch = self.mcp_epoch.load(Ordering::SeqCst);
        let mut guard = McpSnapshotGuard {
            link: self,
            server,
            done: false,
            epoch,
            flight_id: None,
        };
        let answer = self
            .request(
                id,
                HostFrame::McpCall {
                    id,
                    bot: bot.to_string(),
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                    arguments,
                },
            )
            .await;
        self.note_mcp_call(server, &answer, epoch);
        guard.done = true;
        answer
    }

    /// Updates the greeting snapshot from one tool-list answer.
    ///
    /// The greeting is the only frame that announces which servers exist;
    /// listing a server's tools is the first time its state and tool count are
    /// known, so the Settings readout follows that answer rather than showing
    /// the greeting's idle placeholder forever.
    fn note_mcp_tools(&self, server: &str, answer: &Answer, epoch: u64, flight_id: Option<u64>) {
        let flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        if self.mcp_epoch.load(Ordering::SeqCst) != epoch
            || flights.is_superseded(server, flight_id)
        {
            return;
        }
        if !self
            .mcp_servers
            .lock()
            .expect("computer mcp lock")
            .iter()
            .any(|entry| entry.name == server)
        {
            return;
        }
        match answer {
            Answer::McpTools { tools, error: None } => {
                self.mcp_tools
                    .lock()
                    .expect("computer mcp tools lock")
                    .insert(server.to_owned(), tools.to_vec());
                self.mcp_failed_at
                    .lock()
                    .expect("computer mcp failure lock")
                    .remove(server);
            }
            Answer::McpTools { error: Some(_), .. } | Answer::Failed { .. } | Answer::Gone(_) => {
                self.mcp_tools
                    .lock()
                    .expect("computer mcp tools lock")
                    .remove(server);
                self.mcp_failed_at
                    .lock()
                    .expect("computer mcp failure lock")
                    .insert(server.to_owned(), std::time::Instant::now());
            }
            _ => {}
        }
        let mut servers = self.mcp_servers.lock().expect("computer mcp lock");
        let Some(entry) = servers.iter_mut().find(|entry| entry.name == server) else {
            return;
        };
        match answer {
            Answer::McpTools { tools, error: None } => {
                entry.state = McpServerState::Running;
                entry.tool_count = Some(u32::try_from(tools.len()).unwrap_or(u32::MAX));
            }
            Answer::McpTools { error: Some(_), .. } | Answer::Failed { .. } | Answer::Gone(_) => {
                entry.state = McpServerState::Failed;
                entry.tool_count = None;
            }
            _ => {}
        }
    }

    /// Updates the greeting snapshot from one tool-call answer.
    fn note_mcp_call(&self, server: &str, answer: &Answer, epoch: u64) {
        let _flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        if self.mcp_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        let mut servers = self.mcp_servers.lock().expect("computer mcp lock");
        let Some(entry) = servers.iter_mut().find(|entry| entry.name == server) else {
            return;
        };
        match answer {
            Answer::McpResult { .. } => {
                entry.state = McpServerState::Running;
            }
            Answer::Failed { .. } | Answer::Gone(_) => {
                entry.state = McpServerState::Failed;
            }
            _ => {}
        }
    }

    /// Records that one MCP request ended without an answer (timeout, cancel,
    /// dropped future, or disconnect), so the readout does not keep claiming
    /// the server is running or serve stale cached tools.
    fn note_mcp_failed(&self, server: &str, epoch: u64, flight_id: Option<u64>) {
        let flights = self.mcp_lists.lock().expect("computer mcp lists lock");
        if self.mcp_epoch.load(Ordering::SeqCst) != epoch
            || flights.is_superseded(server, flight_id)
        {
            return;
        }
        self.mcp_tools
            .lock()
            .expect("computer mcp tools lock")
            .remove(server);
        let mut servers = self.mcp_servers.lock().expect("computer mcp lock");
        if let Some(entry) = servers.iter_mut().find(|entry| entry.name == server) {
            entry.state = McpServerState::Failed;
            entry.tool_count = None;
        }
    }

    pub(crate) fn declared_screen(&self) -> Option<bool> {
        self.screen.lock().expect("computer screen lock").available
    }

    /// Returns the channel version this Computer negotiated in its Hello.
    #[must_use]
    pub fn channel_version(&self) -> u32 {
        self.version
    }

    /// Returns whether this channel supports one named capability.
    #[must_use]
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.supports(capability)
    }

    /// Returns the recognized optional capabilities negotiated for this channel.
    #[must_use]
    pub fn capabilities(&self) -> &ChannelCapabilities {
        &self.capabilities
    }

    /// Returns the path language this Computer declared in its Hello.
    #[must_use]
    pub fn path_style(&self) -> neha::folder::PathStyle {
        self.path_style
    }

    /// Returns the connection generation this channel was greeted under, when
    /// its daemon named one.
    #[must_use]
    pub fn connection(&self) -> Option<&str> {
        self.connection.as_deref()
    }

    /// Returns the application version the Computer reported, when it did.
    #[must_use]
    pub fn app_version(&self) -> Option<&str> {
        self.metadata.app_version.as_deref()
    }

    /// Returns the build identifier the Computer reported, when it has one.
    #[must_use]
    pub fn build_id(&self) -> Option<&str> {
        self.metadata.build_id.as_deref()
    }

    /// Returns the platform triple this Computer reported, when it did.
    #[must_use]
    pub fn target_triple(&self) -> Option<&str> {
        self.metadata.target_triple.as_deref()
    }

    /// Returns how the Computer said it could receive an update.
    #[must_use]
    pub fn update_capability(&self) -> Option<ComputerUpdateCapability> {
        self.metadata.update_capability.clone()
    }

    pub(crate) fn supports_local_viewing(&self) -> bool {
        let screen = self.screen.lock().expect("computer screen lock");
        screen.available == Some(true) && screen.local_viewing
    }

    pub(crate) fn supports_local_control(&self) -> bool {
        let screen = self.screen.lock().expect("computer screen lock");
        screen.available == Some(true) && screen.local_viewing && screen.local_control
    }

    /// Returns whether the daemon accepts a text input event.
    pub fn supports_text_input(&self) -> bool {
        self.screen
            .lock()
            .expect("computer screen lock")
            .supports_text_input
    }

    /// Returns whether the daemon accepts the horizontal axis of a wheel event.
    pub fn supports_horizontal_wheel(&self) -> bool {
        self.screen
            .lock()
            .expect("computer screen lock")
            .supports_horizontal_wheel
    }

    /// Returns whether the daemon accepts a target-based app scroll.
    pub fn supports_app_scroll_target(&self) -> bool {
        self.screen
            .lock()
            .expect("computer screen lock")
            .supports_app_scroll_target
    }

    /// Returns the operating system the daemon declared, when it named one.
    pub fn platform_os(&self) -> Option<PlatformOs> {
        self.screen.lock().expect("computer screen lock").os
    }

    /// Returns whether the daemon reported an application-control driver.
    #[must_use]
    pub fn has_app_driver(&self) -> bool {
        self.screen
            .lock()
            .expect("computer screen lock")
            .has_app_driver
    }

    /// Records one successful `app_windows` result for `bot`.
    ///
    /// A malformed or truncated result updates nothing: an entry is only
    /// stored from a complete JSON array of window records.
    pub fn record_app_windows(&self, bot: Id, output: &str) {
        let Ok(serde_json::Value::Array(records)) = serde_json::from_str(output) else {
            return;
        };
        let Ok(mut cache) = self.app_metadata.lock() else {
            return;
        };
        let meta = cache.bot_mut(bot);
        for record in records {
            let Some(app_ref) = json_text(&record, "app") else {
                continue;
            };
            let app_name = json_text(&record, "app_name").or_else(|| json_text(&record, "name"));
            let bundle_id =
                json_text(&record, "bundle_id").or_else(|| json_text(&record, "bundleId"));
            // A current daemon reports the canonical identity it derived from
            // the bundle id, executable, or name; an older daemon omits it and
            // keeps the PR 1 derivation below.
            let explicit_canonical = json_text(&record, "canonical_app_id")
                .map(|canonical| canonical.trim().to_owned())
                .filter(|canonical| !canonical.is_empty());
            if let Some(app_name) = app_name {
                let existing = meta.apps.get(&app_ref).cloned();
                let identity_changed = |candidate: &str| {
                    existing
                        .as_ref()
                        .is_some_and(|previous| previous.canonical_app_id != candidate)
                };
                // Only inherit a previously recorded bundle_id when `app_ref`
                // still names the same application.
                let bundle_id = bundle_id.or_else(|| {
                    let prev = existing.as_ref()?;
                    if explicit_canonical
                        .as_deref()
                        .is_some_and(|canonical| canonical != prev.canonical_app_id)
                    {
                        return None;
                    }
                    prev.bundle_id.clone()
                });
                let canonical_app_id = explicit_canonical.unwrap_or_else(|| {
                    neha::computer::canonical_app_id(bundle_id.as_deref(), &app_name)
                });
                if identity_changed(&canonical_app_id) {
                    meta.windows.retain(|_, window| window.app_ref != app_ref);
                    meta.observations
                        .retain(|_, observation| observation.app_ref != app_ref);
                }
                meta.apps.insert(
                    app_ref.clone(),
                    AppIdentityMeta {
                        canonical_app_id,
                        app_name,
                        bundle_id,
                    },
                );
            } else if let Some(existing) = meta.apps.get_mut(&app_ref) {
                let previous_canonical = existing.canonical_app_id.clone();
                if let Some(canonical) = explicit_canonical {
                    if canonical != previous_canonical {
                        existing.bundle_id = bundle_id;
                    } else if let Some(bundle_id) = bundle_id {
                        existing.bundle_id = Some(bundle_id);
                    }
                    existing.canonical_app_id = canonical;
                } else if let Some(bundle_id) = bundle_id {
                    existing.canonical_app_id =
                        neha::computer::canonical_app_id(Some(&bundle_id), &existing.app_name);
                    existing.bundle_id = Some(bundle_id);
                }
                if existing.canonical_app_id != previous_canonical {
                    meta.windows.retain(|_, window| window.app_ref != app_ref);
                    meta.observations
                        .retain(|_, observation| observation.app_ref != app_ref);
                }
            }
            if let Some(window_id) =
                json_text(&record, "window_id").or_else(|| json_text(&record, "id"))
            {
                meta.windows.insert(
                    window_id,
                    WindowMeta {
                        app_ref: app_ref.clone(),
                        title: json_text(&record, "title").unwrap_or_default(),
                    },
                );
            }
        }
    }

    /// Records one successful `app_observe` result for `bot`.
    ///
    /// The first line names the application, window, and observation. A
    /// parenthesized application name fills in an identity the window list
    /// did not report, keeping any bundle id it did; a known window keeps its
    /// title.
    pub fn record_app_observe(&self, bot: Id, output: &str) {
        let Some(header) = parse_app_observe_header(output) else {
            return;
        };
        let Ok(mut cache) = self.app_metadata.lock() else {
            return;
        };
        let meta = cache.bot_mut(bot);
        if let Some(app_name) = header.app_name
            && header.app_ref != "legacy"
        {
            let existing = meta.apps.get(&header.app_ref).cloned();
            let bundle_id = existing.as_ref().and_then(|meta| meta.bundle_id.clone());
            // Keep the daemon-reported canonical identity (such as a Windows
            // executable name when `bundle_id` is absent) instead of
            // overwriting it with a display-name fallback.
            let canonical_app_id =
                existing
                    .map(|meta| meta.canonical_app_id)
                    .unwrap_or_else(|| {
                        neha::computer::canonical_app_id(bundle_id.as_deref(), &app_name)
                    });
            meta.apps.insert(
                header.app_ref.clone(),
                AppIdentityMeta {
                    canonical_app_id,
                    app_name,
                    bundle_id,
                },
            );
        }
        if let Some(window) = &header.window {
            let existing = meta.windows.get(window).cloned();
            let title = existing
                .as_ref()
                .map(|meta| meta.title.clone())
                .unwrap_or_default();
            // The legacy driver names no application handle; keep the window's
            // known owner so it can still resolve through the window list.
            let app_ref = if header.app_ref == "legacy" {
                existing
                    .map(|meta| meta.app_ref)
                    .unwrap_or_else(|| header.app_ref.clone())
            } else {
                header.app_ref.clone()
            };
            meta.windows
                .insert(window.clone(), WindowMeta { app_ref, title });
        }
        meta.observations.insert(
            header.observation,
            ObservationMeta {
                app_ref: header.app_ref,
                window: header.window,
            },
        );
    }

    /// Resolves the real application and window one app tool call targets.
    ///
    /// Returns `None` when the live handle metadata cannot name the call's
    /// application; it never returns a handle such as `app-1` or `window w1`.
    pub fn resolve_app_target(
        &self,
        bot: Id,
        arguments: &serde_json::Value,
    ) -> Option<ResolvedAppTarget> {
        let cache = self.app_metadata.lock().ok()?;
        let meta = cache.bot(bot)?;
        let has_activate = arguments
            .get("actions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|actions| {
                actions.iter().any(|action| {
                    action.get("kind").and_then(serde_json::Value::as_str) == Some("activate")
                })
            });
        let mut target = resolve_app_arguments(meta, arguments)?;
        target.has_activate = has_activate;
        Some(target)
    }

    /// Resolves the real application one normalized screen command targets.
    ///
    /// The approval planner resolves the Model's tool arguments, while dispatch
    /// holds the normalized [`ScreenCommand`] that will actually reach the
    /// daemon. Translating that command back into the same small argument shape
    /// keeps both boundaries on the live handle cache's one target-resolution
    /// rule, including observation refs and `activate` detection.
    pub fn resolve_command_target(
        &self,
        bot: Id,
        command: &ScreenCommand,
    ) -> Option<ResolvedAppTarget> {
        let arguments = match command {
            ScreenCommand::AppObserve { app, window, .. } => {
                json!({ "app": app, "window": window })
            }
            ScreenCommand::AppAct {
                app,
                window,
                action,
                ..
            } => json!({
                "app": app,
                "window": window,
                "actions": [serde_json::to_value(action).ok()?],
            }),
            ScreenCommand::AppTypeSecret { target, .. } => json!({ "target": target }),
            _ => return None,
        };
        self.resolve_app_target(bot, &arguments)
    }

    /// Resolves an `@obs-N:e<id>` element target back to its live `(app_ref, window)`
    /// handle pair so an `app_act` batch without top-level `app`/`window` can
    /// carry its scope across untargeted steps (`wait`, `key`, `observe: true`).
    pub fn resolve_observation_scope(
        &self,
        bot: Id,
        target: &str,
    ) -> Option<(String, Option<String>)> {
        let observation = observation_ref(target)?;
        let cache = self.app_metadata.lock().ok()?;
        let meta = cache.bot(bot)?;
        let obs = meta.observations.get(observation)?;
        Some((obs.app_ref.clone(), obs.window.clone()))
    }

    fn update_permissions(
        &self,
        permissions: Vec<neha_computer::channel::PlatformPermission>,
    ) -> bool {
        let mut screen = self.screen.lock().expect("computer screen lock");
        // A Local daemon that connected before its operating-system grant
        // announced `supports_app_control: false`. Once a later permission
        // observation reports the required grant, open the declared app
        // surface without waiting for a reconnect.
        let accessibility_granted = permissions.iter().any(|permission| {
            matches!(permission.kind.as_str(), "accessibility" | "atspi")
                && permission.state == "granted"
        });
        let opens_apps = screen.has_app_driver && accessibility_granted && !screen.apps;
        let changed = screen.permissions != permissions || opens_apps;
        if !changed {
            return false;
        }
        let macos = screen.requires_macos_permissions();
        screen.permissions = permissions;
        if screen.has_app_driver && accessibility_granted {
            screen.apps = true;
        }
        let macos = macos || screen.requires_macos_permissions();
        screen.restrict_control(macos);
        true
    }

    /// Returns a receiver that turns `true` once the channel is closing.
    ///
    /// The connection handler watches it: a link that a reconnect replaced, or
    /// one the Space disconnected, must stop reading and close its socket
    /// instead of lingering as a second connection for the same Computer.
    #[must_use]
    pub fn closed_signal(&self) -> watch::Receiver<bool> {
        self.closer.subscribe()
    }

    /// Sends a frame that answers no request.
    ///
    /// A screen's open and close frames are notices: the Computer answers on
    /// the screen's own connection, so nothing waits here.
    pub fn notify(&self, frame: HostFrame) -> bool {
        !self.closed.load(std::sync::atomic::Ordering::SeqCst)
            && self.frames.try_send(frame).is_ok()
    }

    /// Sends one notice that must not be lost, or closes the channel.
    ///
    /// The writer's queue is bounded, so a Computer that stopped reading can
    /// refuse the frame. A notice the Computer never heard would leave the
    /// Space and the machine disagreeing about work it still runs; a closed
    /// channel is better, because the Computer ends every session it started
    /// when its channel closes, and the reconnect restates the Space's state
    /// before the machine does any work on it.
    pub fn notify_reliably(&self, frame: HostFrame) -> bool {
        if self.notify(frame) {
            return true;
        }
        self.close();
        false
    }

    /// Sends one control notice that must not be lost, or closes the channel.
    pub fn notify_control(&self, frame: HostFrame) -> bool {
        self.notify_reliably(frame)
    }

    /// Runs one action on the Computer and waits for its result.
    pub async fn act(
        &self,
        id: u64,
        bot: Id,
        action: Action,
        working_dir: Option<&str>,
        access: &neha_computer::channel::AccessFrame,
        env: &[(String, String)],
    ) -> Answer {
        self.act_screen(id, bot, action, working_dir, access, env, &[], None)
            .await
    }

    /// Changes the size of this Hosted Computer's Bot desktops and waits for
    /// the Computer's acknowledgement.
    ///
    /// The Computer answers only after applying the tier, so the caller may
    /// record the setting once the answer says it succeeded. A link that goes
    /// away fails the waiting request, and a replaced link cannot resolve it:
    /// the old link drains its pending requests when it closes.
    pub async fn set_screen_geometry(&self, id: u64, geometry: ScreenGeometry) -> Answer {
        self.request(id, HostFrame::SetScreenGeometry { id, geometry })
            .await
    }

    /// Asks this Computer to change its working directory and waits for the
    /// machine's acknowledgement.
    ///
    /// The Computer answers only after validating, creating, and persisting
    /// the directory on the machine, so the caller may record the setting once
    /// the answer names the canonical path. A Chat's later Runs open the new
    /// directory; a Run already in flight keeps the one it opened.
    pub async fn set_workspace(&self, id: u64, workspace: String) -> Answer {
        self.request(id, HostFrame::SetWorkspace { id, workspace })
            .await
    }

    /// Reads this Computer's owner-configured MCP servers and waits for its
    /// answer.
    ///
    /// Only the caller that already checked ownership sends this frame. The
    /// configuration travels only over this owner-only
    /// channel and is never written to the Space's Record.
    pub async fn mcp_config_get(&self, id: u64) -> Answer {
        self.request(id, HostFrame::McpConfigGet { id }).await
    }

    /// Replaces this Computer's owner-configured MCP servers with the complete
    /// `servers` table and waits for the daemon's answer.
    ///
    /// The daemon validates, saves atomically, and hot-reloads the table; the
    /// answer names the effective configuration, and a successful save is
    /// followed by a `DeviceFrame::McpInventoryUpdated` push.
    pub async fn mcp_config_set(&self, id: u64, servers: Vec<ComputerMcpServerConfig>) -> Answer {
        self.request(id, HostFrame::McpConfigSet { id, servers })
            .await
    }

    /// Asks this Computer to remove one empty Bot folder, best-effort.
    ///
    /// The notice carries no id and asks for no answer; the daemon removes
    /// only an empty, direct, non-symlink child of its current Workspace and
    /// ignores anything else.
    pub fn remove_empty_bot_dir(&self, workspace_dir: &str) -> bool {
        self.notify(HostFrame::RemoveEmptyBotDir {
            workspace_dir: workspace_dir.to_owned(),
        })
    }

    /// Runs one action, naming the screen generation a screen-input action was
    /// decided from.
    ///
    /// `secret_files` are the multi-line credentials the action must find as
    /// private files; the Computer writes each one and names it in the
    /// environment the action gets.
    ///
    /// The Computer refuses the action when its screen moved past that
    /// generation before the action ran, so a control change between the
    /// Space's final check and the action's execution can never let stale
    /// input reach the desktop.
    #[allow(clippy::too_many_arguments)]
    pub async fn act_screen(
        &self,
        id: u64,
        bot: Id,
        action: Action,
        working_dir: Option<&str>,
        access: &neha_computer::channel::AccessFrame,
        env: &[(String, String)],
        secret_files: &[(String, String)],
        screen_generation: Option<u64>,
    ) -> Answer {
        self.request(
            id,
            Self::action_frame(
                id,
                bot,
                action,
                working_dir,
                false,
                access,
                env,
                secret_files,
                screen_generation,
                None,
                false,
                None,
            ),
        )
        .await
    }

    /// Sends one action and reports whether its frame left before the channel
    /// closed.
    ///
    /// A frame that never entered the writer's queue ran nothing, so a caller
    /// holding a binder may bind a replacement channel and send the same
    /// action once more.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn act_screen_attempt(
        &self,
        id: u64,
        bot: Id,
        action: Action,
        working_dir: Option<&str>,
        working_dir_fallback: bool,
        access: &neha_computer::channel::AccessFrame,
        env: &[(String, String)],
        secret_files: &[(String, String)],
        screen_generation: Option<u64>,
        bot_folder: Option<String>,
        ensure_shared: bool,
        workspace: Option<String>,
    ) -> RequestAttempt {
        self.request_authorized(
            id,
            Self::action_frame(
                id,
                bot,
                action,
                working_dir,
                working_dir_fallback,
                access,
                env,
                secret_files,
                screen_generation,
                bot_folder.as_deref(),
                ensure_shared,
                workspace.as_deref(),
            ),
            || None,
        )
        .await
    }

    /// Builds the frame that runs one action.
    #[allow(clippy::too_many_arguments)]
    fn action_frame(
        id: u64,
        bot: Id,
        action: Action,
        working_dir: Option<&str>,
        working_dir_fallback: bool,
        access: &neha_computer::channel::AccessFrame,
        env: &[(String, String)],
        secret_files: &[(String, String)],
        screen_generation: Option<u64>,
        bot_folder: Option<&str>,
        ensure_shared: bool,
        workspace: Option<&str>,
    ) -> HostFrame {
        HostFrame::Action {
            id,
            bot: bot.to_string(),
            action: action.into(),
            bot_folder: bot_folder.map(ToOwned::to_owned),
            ensure_shared,
            working_dir: working_dir.map(ToOwned::to_owned),
            working_dir_fallback,
            access: access.clone(),
            env: env.to_vec(),
            secret_files: secret_files.to_vec(),
            traceparent: neha_telemetry::diagnostics::current_traceparent(),
            screen_generation,

            workspace: workspace.map(ToOwned::to_owned),
        }
    }

    /// Reads a File's bytes from the Computer and waits for them.
    ///
    /// The access the run pinned travels with the request: a read that
    /// verifies an action from an interrupted run must reach what that action
    /// could.
    pub async fn read(
        &self,
        id: u64,
        bot: Id,
        path: &str,
        working_dir: Option<&str>,
        working_dir_fallback: bool,
        access: &neha_computer::channel::AccessFrame,
    ) -> Answer {
        match self
            .read_attempt(
                id,
                bot,
                path,
                working_dir,
                working_dir_fallback,
                access,
                None,
                None,
            )
            .await
        {
            RequestAttempt::Answered(answer) => answer,
            RequestAttempt::NotSentClosed => Answer::Gone(OFFLINE.to_owned()),
        }
    }

    /// Reads a File's bytes, reporting whether the frame left before the
    /// channel closed.
    ///
    /// A frame that never entered the queue ran nothing, so a caller holding
    /// a binder may bind a replacement channel and ask once more.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn read_attempt(
        &self,
        id: u64,
        bot: Id,
        path: &str,
        working_dir: Option<&str>,
        working_dir_fallback: bool,
        access: &neha_computer::channel::AccessFrame,
        bot_folder: Option<String>,
        workspace: Option<String>,
    ) -> RequestAttempt {
        self.request_authorized(
            id,
            HostFrame::Read {
                id,
                bot: bot.to_string(),
                bot_folder,
                path: path.to_owned(),
                working_dir: working_dir.map(ToOwned::to_owned),
                working_dir_fallback,
                access: access.clone(),

                workspace,
            },
            || None,
        )
        .await
    }

    /// Writes a File's bytes on the Computer and waits for its answer.
    ///
    /// The run's access and working directory travel with the request, as for
    /// a read.
    #[allow(clippy::too_many_arguments)]
    pub async fn write(
        &self,
        id: u64,
        bot: Id,
        path: &str,
        bytes: Vec<u8>,
        working_dir: Option<&str>,
        working_dir_fallback: bool,
        access: &neha_computer::channel::AccessFrame,
    ) -> Answer {
        match self
            .write_attempt(
                id,
                bot,
                path,
                &bytes,
                working_dir,
                working_dir_fallback,
                access,
                None,
                None,
            )
            .await
        {
            RequestAttempt::Answered(answer) => answer,
            RequestAttempt::NotSentClosed => Answer::Gone(OFFLINE.to_owned()),
        }
    }

    /// Writes a File's bytes, reporting whether the frame left before the
    /// channel closed.
    ///
    /// The bytes are borrowed, so a caller that rebinds after
    /// [`RequestAttempt::NotSentClosed`] sends the same content again without
    /// consuming it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn write_attempt(
        &self,
        id: u64,
        bot: Id,
        path: &str,
        bytes: &[u8],
        working_dir: Option<&str>,
        working_dir_fallback: bool,
        access: &neha_computer::channel::AccessFrame,
        bot_folder: Option<String>,
        workspace: Option<String>,
    ) -> RequestAttempt {
        self.request_authorized(
            id,
            HostFrame::Write {
                id,
                bot: bot.to_string(),
                bot_folder,
                path: path.to_owned(),
                bytes: URL_SAFE_NO_PAD.encode(bytes),
                working_dir: working_dir.map(ToOwned::to_owned),
                working_dir_fallback,
                access: access.clone(),

                workspace,
            },
            || None,
        )
        .await
    }

    /// Sends one request and waits for the answer that names its id.
    ///
    /// Dropping this future after the frame has been queued cancels the
    /// request on the Computer too, so a timed-out action or a stopped Run
    /// does not hold the Computer's serial action queue behind it.
    pub(crate) async fn request(&self, id: u64, frame: HostFrame) -> Answer {
        match self.request_authorized(id, frame, || None).await {
            RequestAttempt::Answered(answer) => answer,
            // A caller that cannot bind another channel treats a frame that
            // never left as the channel's loss, exactly as it treats an
            // answer that went out and never came back.
            RequestAttempt::NotSentClosed => Answer::Gone(OFFLINE.to_owned()),
        }
    }

    /// Sends one request once `authorize` has had its last word, and waits
    /// for the answer that names its id.
    ///
    /// A caller that checked an authorization before calling cannot know how
    /// long the frame then waits for room in the bounded queue. So the room is
    /// reserved first, `authorize` runs with nothing awaiting between it and
    /// the queue, and the frame enters at once or not at all: a refusal that
    /// lands after the wait queues nothing.
    ///
    /// A channel that closes, or whose writer goes away, before the frame
    /// enters the queue answers [`RequestAttempt::NotSentClosed`]: nothing
    /// ran, so a caller that can bind a replacement channel may send the same
    /// request once more.
    ///
    /// Dropping this future after the frame has been queued cancels the
    /// request on the Computer too, as [`request`](Self::request) does.
    pub(crate) async fn request_authorized(
        &self,
        id: u64,
        frame: HostFrame,
        authorize: impl FnOnce() -> Option<String>,
    ) -> RequestAttempt {
        struct RequestGuard<'a> {
            link: &'a ComputerLink,
            id: u64,
            sent: bool,
            armed: bool,
        }

        impl Drop for RequestGuard<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                if self.sent {
                    self.link.cancel(self.id);
                } else {
                    let _ = self
                        .link
                        .pending
                        .lock()
                        .expect("computer link lock")
                        .remove(&self.id);
                }
            }
        }

        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self.pending.lock().expect("computer link lock");
            if self.is_closed() {
                return RequestAttempt::NotSentClosed;
            }
            if pending.insert(id, sender).is_some() {
                return RequestAttempt::Answered(Answer::Failed(format!(
                    "request {id} is already pending"
                )));
            }
        }
        let mut guard = RequestGuard {
            link: self,
            id,
            sent: false,
            armed: true,
        };
        // `close` may run between the insert and this check: it drains the map,
        // so a request that lost the race is answered here or by that drain.
        if self.is_closed() {
            return RequestAttempt::NotSentClosed;
        }
        // The writer's queue is bounded: a Computer that stops reading must
        // not grow the Space's memory. Room that cannot be had in time fails
        // this request and closes the channel, so its run ends instead of
        // waiting forever. A writer that went away while the frame waited is
        // not the same loss: the receiver is dropped, nothing entered the
        // queue, and the request may be sent again over a replacement channel.
        let room =
            tokio::time::timeout(self.frame_timeout(), self.frames.clone().reserve_owned()).await;
        let room = match room {
            Ok(Ok(room)) => room,
            // The writer dropped its receiving half, so no frame can leave
            // this channel any more. Nothing was queued; the guard stays armed
            // so its drop forgets the pending request, and the channel closes
            // now rather than when the reader notices, so a rebind cannot
            // treat this dead channel as live.
            Ok(Err(_)) => {
                self.close();
                return RequestAttempt::NotSentClosed;
            }
            // The queue stayed full for the whole deadline: the Computer is
            // wedged, and the request's outcome cannot be known.
            Err(_) => {
                guard.armed = false;
                self.close();
                return RequestAttempt::Answered(Answer::Gone(OFFLINE.to_owned()));
            }
        };
        // The channel may close while the frame waited for room. Nothing has
        // left, so say so: the caller can bind a replacement channel and send
        // the request again, while an answer for a frame that did leave never
        // allows a replay.
        if self.is_closed() {
            return RequestAttempt::NotSentClosed;
        }
        // The last word before the frame leaves. Nothing awaits between it
        // and the queue below, so whatever it refuses cannot execute.
        if let Some(reason) = authorize() {
            // Nothing was queued; the guard forgets the request on its way
            // out.
            return RequestAttempt::Answered(Answer::Failed(reason));
        }
        room.send(frame);
        guard.sent = true;
        let answer = match receiver.await {
            Ok(answer) => answer,
            Err(_) => Answer::Gone(OFFLINE.to_owned()),
        };
        guard.armed = false;
        RequestAttempt::Answered(answer)
    }

    /// Forgets a request whose caller stopped waiting and tells the Computer
    /// to stop it if the channel is still open.
    ///
    /// The notice must arrive. The caller has stopped waiting, so the
    /// Computer's answer would be dropped, and a request that keeps running
    /// after that is work nobody is waiting for: an action of a stopped Run,
    /// or a session whose id the Space never learns. A queue that cannot take
    /// the notice closes the channel, and the Computer ends everything it
    /// runs for it when its channel ends.
    pub fn cancel(&self, id: u64) {
        let removed = self
            .pending
            .lock()
            .expect("computer link lock")
            .remove(&id)
            .is_some();
        if removed {
            self.notify_reliably(HostFrame::Cancel { id });
        }
    }

    /// Resolves the request an answer names; an unknown id is ignored.
    pub fn deliver(&self, id: u64, answer: Answer) {
        let sender = self.pending.lock().expect("computer link lock").remove(&id);
        if let Some(sender) = sender {
            let _ = sender.send(answer);
        }
    }

    /// Returns how many requests this channel still owes an answer.
    ///
    /// A draining Worker waits for this count to reach zero before it stops,
    /// so an Action that is already on the Computer still gets its result.
    #[must_use]
    pub fn pending_actions(&self) -> usize {
        self.pending
            .lock()
            .map(|pending| pending.len())
            .unwrap_or(0)
    }

    /// Fails every pending request and refuses new ones.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // A closed connection's handles can never resolve again.
        if let Ok(mut cache) = self.app_metadata.lock() {
            cache.bots.clear();
        }
        // `send_replace` also works when no handler subscribed yet: it stores
        // the value, so a later subscriber still sees the closed channel.
        let _ = self.closer.send_replace(true);
        let pending: Vec<Pending> = self
            .pending
            .lock()
            .expect("computer link lock")
            .drain()
            .map(|(_, sender)| sender)
            .collect();
        for sender in pending {
            let _ = sender.send(Answer::Gone(OFFLINE.to_owned()));
        }
    }

    /// Returns whether the channel is closing.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Returns a signal that turns `true` once no frame can be dispatched.
    #[must_use]
    pub fn writer_stopped_signal(&self) -> watch::Receiver<bool> {
        self.writer_stopped.subscribe()
    }

    /// Records that the writer has stopped dispatching frames.
    pub fn mark_writer_stopped(&self) {
        let _ = self.writer_stopped.send_replace(true);
    }

    /// Keeps an abort handle for a writer the connection handler joins.
    pub fn set_writer_abort(&self, abort: tokio::task::AbortHandle) {
        *self.writer_abort.lock().expect("computer writer lock") = Some(abort);
    }

    /// Forces a stalled writer to stop; the handler still awaits its join.
    pub fn abort_writer(&self) {
        if let Some(abort) = self
            .writer_abort
            .lock()
            .expect("computer writer lock")
            .take()
        {
            abort.abort();
        }
    }
}

/// Returns the request id and answer a Computer frame carries.
///
/// `Pong`, `Hello`, and a screen's outcome answer no request, so they return
/// `None`; the caller uses `Pong` for the heartbeat, refuses a repeated
/// `Hello`, and hands a screen's outcome to the viewer waiting on it.
#[must_use]
pub fn answer(frame: DeviceFrame) -> Option<(u64, Answer)> {
    match frame {
        DeviceFrame::Result {
            id,
            status,
            output,
            picture,
            ui_preview,
        } => {
            let error = match status {
                ActionStatus::Succeeded => None,
                // The wire result carries no separate failure text; the output
                // is what the Computer says about the failure.
                _ if output.text.trim().is_empty() => {
                    Some("the action failed on the Computer".to_owned())
                }
                _ => Some(output.text.clone()),
            };
            Some((
                id,
                Answer::ActionResult {
                    result: ActionResult {
                        status,
                        output,
                        error,
                        usage: Box::new(neha::usage::Usage::default()),
                    },
                    picture: picture.and_then(decode_picture),
                    ui_preview,
                },
            ))
        }
        // A document result above the picture bound is refused before any of
        // its pictures are decoded: the engine never renders that many, so
        // the frame is not an answer the Space asked for.
        DeviceFrame::DocumentResult { id, pictures, .. }
            if pictures.len() > MAX_DOCUMENT_PICTURES =>
        {
            Some((
                id,
                Answer::Failed(format!(
                    "the Computer sent {} rendered pages; one document result carries at most {MAX_DOCUMENT_PICTURES}",
                    pictures.len()
                )),
            ))
        }
        DeviceFrame::DocumentResult {
            id,
            status,
            output,
            pictures,
        } => {
            let error = match status {
                ActionStatus::Succeeded => None,
                _ if output.text.trim().is_empty() => {
                    Some("the action failed on the Computer".to_owned())
                }
                _ => Some(output.text.clone()),
            };
            Some((
                id,
                Answer::DocumentResult {
                    result: ActionResult {
                        status,
                        output,
                        error,
                        usage: Box::new(neha::usage::Usage::default()),
                    },
                    pictures: pictures.into_iter().filter_map(decode_picture).collect(),
                },
            ))
        }
        DeviceFrame::Bytes { id, bytes } => Some((
            id,
            match URL_SAFE_NO_PAD.decode(bytes) {
                Ok(bytes) => Answer::Bytes(bytes),
                Err(_) => Answer::Failed("the Computer sent bytes that are not base64".to_owned()),
            },
        )),
        DeviceFrame::Failed { id, message } => Some((id, Answer::Failed(message))),
        DeviceFrame::ScreenGeometryApplied { id, error } => {
            Some((id, Answer::ScreenGeometryApplied { error }))
        }
        DeviceFrame::WorkspaceUpdated {
            id,
            workspace,
            error,
        } => Some((id, Answer::WorkspaceUpdated { workspace, error })),
        DeviceFrame::McpTools {
            id, tools, error, ..
        } => Some((
            id,
            Answer::McpTools {
                tools: tools.unwrap_or_default(),
                error,
            },
        )),
        DeviceFrame::McpResult {
            id,
            content,
            is_error,
        } => Some((
            id,
            Answer::McpResult {
                content: content
                    .into_iter()
                    .map(|block| match block {
                        McpContentBlock::Text { text } => McpResultBlock::Text(text),
                        McpContentBlock::Image { picture } => match decode_picture(picture) {
                            Some(picture) => McpResultBlock::Picture(picture),
                            None => McpResultBlock::Text(
                                "[an image from the MCP server could not be decoded]".to_owned(),
                            ),
                        },
                    })
                    .collect(),
                is_error,
            },
        )),
        DeviceFrame::McpConfig { id, servers, error } => {
            Some((id, Answer::McpConfig { servers, error }))
        }
        // A screen's outcome belongs to its own connection: the Space reads
        // these frames to tell a waiting viewer what happened.
        DeviceFrame::ScreenFailed { .. }
        | DeviceFrame::ControlRejected { .. }
        | DeviceFrame::ScreenStopped { .. }
        | DeviceFrame::ProcessEnded { .. }
        | DeviceFrame::ProcessWatchFired { .. }
        | DeviceFrame::ProcessSync { .. }
        | DeviceFrame::McpInventoryUpdated { .. }
        | DeviceFrame::UpdateProgress { .. }
        | DeviceFrame::Hello { .. }
        | DeviceFrame::Permissions { .. }
        | DeviceFrame::Pong => None,
    }
}

/// Decodes the picture one result carried.
///
/// The bytes are ignored when they are not the wire's base64 alphabet: a
/// picture is optional, and not even a malformed one may lose the action's
/// result.
fn decode_picture(picture: WirePicture) -> Option<PictureBytes> {
    let bytes = URL_SAFE_NO_PAD.decode(picture.bytes).ok()?;
    Some(PictureBytes {
        media_type: picture.media_type,
        bytes,
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    })
}

/// Marks one MCP request's snapshot outcome when its future is dropped before
/// an answer arrives (timeout, cancel, or channel loss).
struct McpSnapshotGuard<'a> {
    link: &'a ComputerLink,
    server: &'a str,
    done: bool,
    epoch: u64,
    flight_id: Option<u64>,
}

impl Drop for McpSnapshotGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.link
                .note_mcp_failed(self.server, self.epoch, self.flight_id);
        }
    }
}

/// Removes a spawned list flight even if its task panics or is dropped before
/// a normal completion, but never removes a newer greeting epoch's or newer
/// live flight's entry.
struct McpListFlightGuard {
    link: Arc<ComputerLink>,
    server: String,
    epoch: u64,
    flight_id: u64,
}

impl Drop for McpListFlightGuard {
    fn drop(&mut self) {
        let mut flights = self.link.mcp_lists.lock().expect("computer mcp lists lock");
        if self.link.mcp_epoch.load(Ordering::SeqCst) != self.epoch {
            return;
        }
        if flights
            .active
            .get(&self.server)
            .is_some_and(|entry| entry.flight_id == self.flight_id)
        {
            flights.active.remove(&self.server);
        }
    }
}

/// Converts one `McpList` answer into the result shared by its waiters.
fn mcp_list_result(answer: Answer) -> Result<Vec<McpToolInfo>, String> {
    match answer {
        Answer::McpTools { tools, error } => match error {
            Some(reason) => Err(reason),
            None => Ok(tools),
        },
        Answer::Failed(reason) | Answer::Gone(reason) => Err(reason),
        _ => Err("the Computer answered a Computer MCP list request unexpectedly".to_owned()),
    }
}

/// Every Computer channel a Space has, by Computer.
pub struct ComputerLinks {
    links: Mutex<HashMap<Id, Arc<ComputerLink>>>,
    /// Invalidates live views without writing runtime observations to the record.
    changes: tokio::sync::broadcast::Sender<Id>,
    /// Channel-only lifecycle changes (register, disconnect, forget). The
    /// worker manager subscribes here so view-only invalidations (`phase`,
    /// `draining`, `start_failed`) reach clients without feeding back into the
    /// manager's reconcile or backoff loop.
    channel_changes: tokio::sync::broadcast::Sender<Id>,
    /// Background-process changes, so a capable client re-reads its view.
    ///
    /// The payload names the acting User whose process changed; `None` is a
    /// whole-Computer change (reset, drain) every reader of the machine must
    /// re-read. A change is private conversation activity between one User and
    /// a shared Bot, so it must not ping every other User of the same Computer.
    background_changes: tokio::sync::broadcast::Sender<(Id, Option<Id>)>,
    /// Whether Hosted Computers run in worker containers, so a Hosted
    /// Computer's channel is as necessary as a Local Computer's.
    hosted_workers: bool,
    /// The public Host a worker-backed Computer sends for its Space, when the
    /// deployment has one.
    public_host: Mutex<Option<String>>,
    /// The origin a worker-backed Hosted Computer's daemon reaches for this
    /// Space, when the deployment configures `NEHA_BOT_SPACE_URL`.
    worker_space_url: Mutex<Option<String>>,
    /// The access capabilities each Computer last declared. Kept after the
    /// channel goes away: a machine's runtime does not change with its
    /// connection, and a Bot update while it is offline still must not widen
    /// access the machine cannot serve.
    access: Mutex<HashMap<Id, AccessCapabilities>>,
    /// The origin each connected Local Computer reaches the Space through.
    origins: Mutex<HashMap<Id, String>>,
    /// What each granted Local Computer last reported it may read and refuses.
    /// Kept after the channel goes away, like its access capabilities, so a
    /// resumed Run's read card can still judge a target.
    read_isolation: Mutex<HashMap<Id, neha_computer::channel::ReadIsolationReport>>,
    /// Serializes channel registration with a Local Computer revocation.
    ///
    /// A handshake holds this from its final token check through publishing
    /// its link; a revoke holds it from deleting the token through closing the
    /// link. A channel can therefore be before the revoke or after it, never
    /// register behind its back.
    revocations: tokio::sync::Mutex<()>,
    /// Computers whose link is gone but whose writer has not confirmed stop.
    stopping: Mutex<HashMap<Id, Arc<ComputerLink>>>,
    /// Computers whose maintenance link is gone but whose loop has not dropped
    /// its socket sink yet.
    stopping_maintenance: Mutex<HashMap<Id, Arc<MaintenanceLink>>>,
    /// The Space-wide request counter; every request on every channel uses it.
    next_id: Arc<AtomicU64>,
    /// Shared per-Space frame-send timeout (ms).
    frame_timeout_ms: Arc<AtomicU64>,
    /// Per-Space Hosted screen-size acknowledgement timeout (ms).
    screen_geometry_timeout_ms: AtomicU64,
    /// Per-Space Computer WebSocket `Hello` timeout (ms).
    hello_timeout_ms: AtomicU64,
    /// Per-Space Computer MCP discovery budget (ms).
    mcp_discovery_budget_ms: AtomicU64,
    /// Per-Space process-session sweep interval (broadcast via `watch` so a
    /// running test fixture switches immediately).
    process_session_sweep_interval: watch::Sender<Duration>,
    /// The live `update_only` maintenance channels, by Computer.
    ///
    /// A Local Computer that is online in no working link but still paired may
    /// hold one, so the Space can deliver an update to it without sending any
    /// work it cannot understand.
    maintenance_links: Mutex<HashMap<Id, Arc<MaintenanceLink>>>,
    /// Why each offline Computer was last refused a working channel.
    ///
    /// Kept until the Computer reconnects with a working channel or is
    /// revoked, deleted, or forgotten, so its owner can see why it went away.
    last_rejection: Mutex<HashMap<Id, ComputerRejection>>,
    /// The update targets whose `UpdateRequired` push was already delivered.
    update_notices: Mutex<UpdateNotices>,
    /// The remote update each Local Computer is applying or last applied, by
    /// Computer.
    ///
    /// Kept beside the links rather than on them, because an update restarts
    /// the daemon: the outcome arrives on the replacement channel, and a
    /// rollback or failure must stay visible on the old version's channel.
    updates: Mutex<HashMap<Id, TrackedUpdate>>,
}

/// The most distinct update targets remembered for push deduplication.
const MAX_UPDATE_NOTICES: usize = 1024;

/// One `(Computer, target version, target build)` push already delivered.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct UpdateNoticeKey {
    computer: Id,
    target_version: String,
    target_build_id: Option<String>,
}

/// A bounded in-process record of the update pushes already delivered.
#[derive(Default)]
struct UpdateNotices {
    seen: HashSet<UpdateNoticeKey>,
    order: VecDeque<UpdateNoticeKey>,
}

impl UpdateNotices {
    /// Records one target, returning whether it is new, and evicts the oldest
    /// entries past [`MAX_UPDATE_NOTICES`].
    fn claim(&mut self, key: UpdateNoticeKey) -> bool {
        if !self.seen.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > MAX_UPDATE_NOTICES {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
        true
    }

    /// Releases one previously claimed target after delivery did not reach
    /// any live push subscription, so a later reconnect may retry it.
    fn release(&mut self, key: &UpdateNoticeKey) {
        if self.seen.remove(key) {
            self.order.retain(|entry| entry != key);
        }
    }

    /// Forgets every target for one Computer, after a revoke or deletion.
    fn remove_computer(&mut self, computer: Id) {
        self.seen.retain(|key| key.computer != computer);
        self.order.retain(|key| key.computer != computer);
    }
}

/// A live Local watch belongs to this particular channel. A replacement
/// channel starts with zero watches, even while the old viewer tears down.
pub(crate) struct LocalViewer<'a> {
    link: &'a ComputerLink,
    changes: &'a tokio::sync::broadcast::Sender<Id>,
}
impl Drop for LocalViewer<'_> {
    fn drop(&mut self) {
        self.link.local_viewers.fetch_sub(1, Ordering::Relaxed);
        let _ = self.changes.send(self.link.computer);
    }
}

impl Default for ComputerLinks {
    fn default() -> Self {
        Self::new()
    }
}

impl ComputerLinks {
    /// Returns how many Computers have a live channel.
    #[must_use]
    pub fn connected(&self) -> usize {
        self.links.lock().map(|links| links.len()).unwrap_or(0)
    }

    /// Builds a Space with no connected Computer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            links: Mutex::new(HashMap::new()),
            changes: tokio::sync::broadcast::Sender::new(512),
            channel_changes: tokio::sync::broadcast::Sender::new(512),
            background_changes: tokio::sync::broadcast::Sender::new(512),
            hosted_workers: false,
            public_host: Mutex::new(None),
            worker_space_url: Mutex::new(None),
            access: Mutex::new(HashMap::new()),
            origins: Mutex::new(HashMap::new()),
            read_isolation: Mutex::new(HashMap::new()),
            revocations: tokio::sync::Mutex::new(()),
            stopping: Mutex::new(HashMap::new()),
            stopping_maintenance: Mutex::new(HashMap::new()),
            next_id: Arc::new(AtomicU64::new(1)),
            frame_timeout_ms: Arc::new(AtomicU64::new(
                u64::try_from(FRAME_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            )),
            screen_geometry_timeout_ms: AtomicU64::new(
                u64::try_from(SCREEN_GEOMETRY_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            ),
            hello_timeout_ms: AtomicU64::new(
                u64::try_from(COMPUTER_HELLO_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            ),
            mcp_discovery_budget_ms: AtomicU64::new(
                u64::try_from(neha::computer::COMPUTER_MCP_DISCOVERY_BUDGET.as_millis())
                    .unwrap_or(u64::MAX),
            ),
            process_session_sweep_interval: watch::channel(PROCESS_SESSION_SWEEP_INTERVAL).0,
            maintenance_links: Mutex::new(HashMap::new()),
            last_rejection: Mutex::new(HashMap::new()),
            update_notices: Mutex::new(UpdateNotices::default()),
            updates: Mutex::new(HashMap::new()),
        }
    }

    /// Returns this Space's frame-send timeout.
    #[must_use]
    pub fn frame_timeout(&self) -> Duration {
        Duration::from_millis(self.frame_timeout_ms.load(Ordering::Relaxed))
    }

    /// Returns this Space's Hosted screen-geometry acknowledgement timeout.
    #[must_use]
    pub fn screen_geometry_timeout(&self) -> Duration {
        Duration::from_millis(self.screen_geometry_timeout_ms.load(Ordering::Relaxed))
    }

    /// Returns this Space's Computer `Hello` greeting timeout.
    #[must_use]
    pub fn hello_timeout(&self) -> Duration {
        Duration::from_millis(self.hello_timeout_ms.load(Ordering::Relaxed))
    }

    /// Returns this Space's Computer MCP automatic discovery budget.
    #[must_use]
    pub fn mcp_discovery_budget(&self) -> Duration {
        Duration::from_millis(self.mcp_discovery_budget_ms.load(Ordering::Relaxed))
    }

    /// Subscribes to this Space's process-session sweep interval.
    #[must_use]
    pub(crate) fn process_session_sweep_interval(&self) -> watch::Receiver<Duration> {
        self.process_session_sweep_interval.subscribe()
    }

    /// Returns a clone of the Computer view-change broadcast sender for test waits.
    ///
    /// This bus carries both channel connect/disconnect notifications and
    /// view-only updates such as `ComputeMeter::on_disconnected` clearing
    /// `awake_since`, matching what live clients subscribe to.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn changes_sender_for_test(&self) -> tokio::sync::broadcast::Sender<Id> {
        self.changes.clone()
    }

    /// Shortens Computer link, greeting, discovery, and sweep timeouts on this
    /// instance for fast test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_fast_timeouts_for_test(&self) {
        self.frame_timeout_ms.store(250, Ordering::Relaxed);
        self.screen_geometry_timeout_ms
            .store(500, Ordering::Relaxed);
        self.hello_timeout_ms.store(200, Ordering::Relaxed);
        self.mcp_discovery_budget_ms.store(200, Ordering::Relaxed);
        self.process_session_sweep_interval
            .send_replace(Duration::from_millis(250));
    }

    /// Builds a Space whose Hosted Computers are worker-backed.
    #[must_use]
    pub fn with_hosted_workers() -> Self {
        Self {
            hosted_workers: true,
            ..Self::new()
        }
    }

    /// Records the public Host a worker-backed Computer sends.
    pub fn set_public_host(&self, host: Option<String>) {
        if let Ok(mut current) = self.public_host.lock() {
            *current = host.filter(|host| !host.trim().is_empty());
        }
    }

    /// Returns the public Host a worker-backed Computer sends.
    #[must_use]
    pub fn public_host(&self) -> Option<String> {
        self.public_host.lock().ok().and_then(|host| host.clone())
    }

    /// Records the origin worker-backed Hosted Computers send for this Space.
    pub fn set_worker_space_url(&self, url: Option<String>) {
        if let Ok(mut current) = self.worker_space_url.lock() {
            *current = url.filter(|url| !url.trim().is_empty());
        }
    }

    /// Returns the origin worker-backed Hosted Computers send for this Space.
    #[must_use]
    pub fn worker_space_url(&self) -> Option<String> {
        self.worker_space_url
            .lock()
            .ok()
            .and_then(|url| url.clone())
    }

    /// Returns whether Hosted Computers need a connected worker channel.
    #[must_use]
    pub fn hosted_workers(&self) -> bool {
        self.hosted_workers
    }

    /// Returns the active screen declaration, applying the deployment default
    /// for an asleep worker or a greeting that omitted the capability.
    #[must_use]
    pub fn screen(
        &self,
        computer: Id,
        kind: &str,
    ) -> (bool, Vec<neha_computer::channel::PlatformPermission>) {
        let declared = self
            .link(computer)
            .map(|link| link.screen.lock().expect("computer screen lock").clone())
            .unwrap_or_default();
        let available = match kind {
            "hosted" => self.hosted_workers() && declared.available.unwrap_or(true),
            "local" => declared.available.unwrap_or(false),
            _ => false,
        };
        (available, declared.permissions)
    }

    /// Tells subscribed clients that one Computer's runtime facts changed.
    ///
    /// The record cannot hold process-local observations such as
    /// `awake_since` or a drain reason, so a connection or lifecycle change
    /// that the projection did not record has to invalidate live views itself.
    pub(crate) fn notify_change(&self, computer: Id) {
        let _ = self.changes.send(computer);
    }

    /// Tells both subscribed clients and the worker manager that one Computer's
    /// channel connected or disconnected.
    fn notify_channel_change(&self, computer: Id) {
        let _ = self.channel_changes.send(computer);
        let _ = self.changes.send(computer);
    }

    pub(crate) fn local_viewer<'a>(&'a self, link: &'a ComputerLink) -> LocalViewer<'a> {
        link.local_viewers.fetch_add(1, Ordering::Relaxed);
        self.notify_change(link.computer);
        LocalViewer {
            link,
            changes: &self.changes,
        }
    }

    pub(crate) fn supports_local_control(&self, computer: Id) -> bool {
        self.link(computer)
            .is_some_and(|link| link.supports_local_control())
    }

    pub(crate) fn supports_local_viewing(&self, computer: Id) -> bool {
        self.link(computer)
            .is_some_and(|link| link.supports_local_viewing())
    }

    /// Returns whether the Computer's channel accepts a text input event.
    #[must_use]
    pub fn supports_text_input(&self, computer: Id) -> bool {
        self.link(computer)
            .is_some_and(|link| link.supports_text_input())
    }

    /// Returns whether the Computer's channel accepts the horizontal wheel
    /// axis.
    #[must_use]
    pub fn supports_horizontal_wheel(&self, computer: Id) -> bool {
        self.link(computer)
            .is_some_and(|link| link.supports_horizontal_wheel())
    }

    /// Returns whether the Computer's channel accepts a target-based app
    /// scroll.
    #[must_use]
    pub fn supports_app_scroll_target(&self, computer: Id) -> bool {
        self.link(computer)
            .is_some_and(|link| link.supports_app_scroll_target())
    }

    /// Returns the operating system the Computer's daemon declared, when it
    /// named one.
    #[must_use]
    pub fn platform_os(&self, computer: Id) -> Option<PlatformOs> {
        self.link(computer).and_then(|link| link.platform_os())
    }

    /// Returns whether a Computer of `kind` has an application-control driver.
    ///
    /// Only a Local Computer can carry a driver; a Hosted or SSH Computer
    /// never offers local application control.
    #[must_use]
    pub fn has_app_driver(&self, computer: Id, kind: &str) -> bool {
        kind == "local"
            && self
                .link(computer)
                .is_some_and(|link| link.has_app_driver())
    }

    /// Returns whether one operating-system permission is granted on
    /// `computer`, or `None` when the Computer has no live channel.
    #[must_use]
    pub fn permission_granted(&self, computer: Id, kind: &str) -> Option<bool> {
        let link = self.link(computer)?;
        let screen = link.screen.lock().ok()?;
        Some(screen.permission_granted(kind))
    }

    /// Records one successful `app_windows` result for `bot` on `computer`.
    pub fn record_app_windows(&self, computer: Id, bot: Id, output: &str) {
        if let Some(link) = self.link(computer) {
            link.record_app_windows(bot, output);
        }
    }

    /// Records one successful `app_observe` result for `bot` on `computer`.
    pub fn record_app_observe(&self, computer: Id, bot: Id, output: &str) {
        if let Some(link) = self.link(computer) {
            link.record_app_observe(bot, output);
        }
    }

    /// Resolves the real application and window one app tool call targets.
    ///
    /// The handle metadata lives on the live channel, so an offline Computer
    /// or an unknown application answers `None`; callers fall back to a
    /// handle-free label.
    pub fn resolve_app_target(
        &self,
        computer: Id,
        bot: Id,
        arguments: &serde_json::Value,
    ) -> Option<ResolvedAppTarget> {
        self.link(computer)
            .and_then(|link| link.resolve_app_target(bot, arguments))
    }

    pub(crate) fn screen_viewers(&self, computer: Id) -> u32 {
        self.link(computer)
            .map_or(0, |link| link.local_viewers.load(Ordering::Relaxed))
    }

    pub(crate) fn changes(&self) -> tokio::sync::broadcast::Receiver<Id> {
        self.changes.subscribe()
    }

    /// Subscribes only to channel connect/disconnect notifications.
    pub(crate) fn channel_changes(&self) -> tokio::sync::broadcast::Receiver<Id> {
        self.channel_changes.subscribe()
    }

    /// Subscribes to background-process changes.
    pub(crate) fn background_changes(&self) -> tokio::sync::broadcast::Receiver<(Id, Option<Id>)> {
        self.background_changes.subscribe()
    }

    /// Tells capable clients that one Computer's background processes changed.
    ///
    /// `acting` is the User whose process changed, so only that User and the
    /// Computer's Owner re-read. `None` is reserved for a change to the whole
    /// machine, which every User of its Bots must see.
    pub(crate) fn notify_background_changed(&self, computer: Id, acting: Option<Id>) {
        let _ = self.background_changes.send((computer, acting));
    }

    pub(crate) fn update_permissions(
        &self,
        link: &Arc<ComputerLink>,
        permissions: Vec<neha_computer::channel::PlatformPermission>,
    ) {
        if link.update_permissions(permissions)
            && self
                .link(link.computer)
                .is_some_and(|current| Arc::ptr_eq(&current, link))
        {
            self.notify_change(link.computer);
        }
    }

    /// Evaluates the connected Local Computer's application-control readiness.
    fn app_control_state(&self, computer: Id) -> Result<(), &'static str> {
        let Some(link) = self.link(computer) else {
            return Err("offline");
        };
        let Ok(screen) = link.screen.lock() else {
            return Err("unsupported");
        };
        if !screen.has_app_driver {
            return Err("unsupported");
        }
        if screen.permission_granted("accessibility") {
            Ok(())
        } else {
            Err("permission_required")
        }
    }

    /// Whether the connected Local Computer currently offers application control.
    pub fn app_control(&self, computer: Id, kind: &str) -> bool {
        kind == "local" && self.app_control_state(computer).is_ok()
    }

    /// Why a Local Computer does not currently offer application control
    /// (`"offline"`, `"unsupported"`, `"permission_required"`, or `"disabled"`
    /// when the channel itself is ready).
    #[must_use]
    pub(crate) fn app_control_unavailable_reason(&self, computer: Id) -> &'static str {
        self.app_control_state(computer).err().unwrap_or("disabled")
    }

    /// Whether the acting account may operate this Computer's applications.
    pub(crate) fn offers_apps(
        &self,
        computer: &neha_record::state::ComputerView,
        acting: Id,
    ) -> bool {
        computer.owner == acting
            && computer.kind == "local"
            && self.has_app_driver(computer.id, &computer.kind)
    }

    /// Whether the acting account may use this Computer's local MCP servers.
    ///
    /// Only the machine's owner decides what its MCP servers run, and only a
    /// live channel that speaks the Computer MCP version can serve them; an
    /// older channel stays online but cannot answer MCP requests, and an SSH
    /// Computer dials no daemon and runs none.
    pub(crate) fn offers_computer_mcp(
        &self,
        computer: &neha_record::state::ComputerView,
        acting: Id,
    ) -> bool {
        computer.kind != "ssh"
            && computer.owner == acting
            && self
                .link(computer.id)
                .is_some_and(|link| link.has_capability(COMPUTER_MCP_CAPABILITY))
    }

    /// The Computer-local MCP servers this Computer's current greeting
    /// reported.
    #[must_use]
    pub fn mcp_servers(&self, computer: Id) -> Vec<McpServerInfo> {
        self.link(computer)
            .map(|link| link.mcp_servers())
            .unwrap_or_default()
    }

    /// The configuration error this Computer's last greeting reported.
    #[must_use]
    pub fn mcp_error(&self, computer: Id) -> Option<String> {
        self.link(computer).and_then(|link| link.mcp_error())
    }

    /// Asks a live Computer to remove one empty Bot folder, best-effort.
    ///
    /// An offline Computer has no channel to receive the frame, and a folder
    /// left behind is harmless. The daemon enforces the path fence and never
    /// deletes a non-empty folder.
    pub fn remove_empty_bot_dir(&self, computer: Id, workspace_dir: &str) -> bool {
        self.link(computer)
            .is_some_and(|link| link.remove_empty_bot_dir(workspace_dir))
    }

    /// Returns the tools last listed for one Computer MCP server.
    #[must_use]
    pub fn mcp_cached_tools(&self, computer: Id, server: &str) -> Option<Vec<McpToolInfo>> {
        self.link(computer)
            .and_then(|link| link.mcp_cached_tools(server))
    }

    /// Returns whether automatic discovery skips one server after a failure.
    #[must_use]
    pub fn mcp_discovery_in_cooldown(&self, computer: Id, server: &str) -> bool {
        self.link(computer)
            .is_some_and(|link| link.mcp_discovery_in_cooldown(server))
    }

    /// Records one successful tool-list answer for a server.
    pub fn mcp_note_tools(&self, computer: Id, server: &str, tools: &[McpToolInfo]) {
        if let Some(link) = self.link(computer) {
            link.mcp_note_tools(server, tools);
        }
    }

    /// Records one failed automatic discovery for a server.
    pub fn mcp_note_discovery_failure(&self, computer: Id, server: &str) {
        if let Some(link) = self.link(computer) {
            link.mcp_note_discovery_failure(server);
        }
    }

    /// Starts one background cold start for a server that missed automatic
    /// discovery's short budget.
    ///
    /// The task owns its own request and caches the tools through the link
    /// when they arrive, so a later Run's discovery is instantaneous without
    /// any Run waiting for it.
    pub fn mcp_warm_list(&self, computer: Id, server: &str) {
        let Some(link) = self.link(computer) else {
            return;
        };
        if link.mcp_cached_tools(server).is_none() {
            let _ = link.mcp_list_flight(server);
        }
    }

    /// Only the isolated Hosted desktop offers screen actions and remote control.
    #[must_use]
    pub fn offers_screen(&self, computer: Id, kind: &str) -> bool {
        kind == "hosted" && self.screen(computer, kind).0
    }

    /// Returns whether the Computer's channel is up.
    #[must_use]
    pub fn online(&self, computer: Id) -> bool {
        self.links
            .lock()
            .expect("computer links lock")
            .contains_key(&computer)
    }

    /// Returns how many requests the Computer's channel still owes.
    ///
    /// A Computer with no live channel has no request in flight.
    #[must_use]
    pub fn pending_actions(&self, computer: Id) -> usize {
        self.link(computer).map_or(0, |link| link.pending_actions())
    }

    /// Returns the Computer's channel, when it is up.
    #[must_use]
    pub fn link(&self, computer: Id) -> Option<Arc<ComputerLink>> {
        self.links
            .lock()
            .expect("computer links lock")
            .get(&computer)
            .cloned()
    }

    /// Returns the channel version a live Computer negotiated, when it is up.
    ///
    /// A Computer with no live channel has no negotiated version.
    #[must_use]
    pub fn channel_version(&self, computer: Id) -> Option<u32> {
        self.link(computer).map(|link| link.channel_version())
    }

    /// Returns whether a live Computer's channel supports one capability.
    #[must_use]
    pub fn has_capability(&self, computer: Id, capability: &str) -> bool {
        self.link(computer)
            .is_some_and(|link| link.has_capability(capability))
    }

    /// Returns whether a live Computer's channel understands the
    /// per-application authorization fields (`authorized_app_id` and
    /// `allow_foreground`) on application commands.
    ///
    /// A Computer on an older channel omits the fields and keeps its previous
    /// behavior; the Space's own pre-dispatch checks still apply.
    #[must_use]
    pub fn has_app_auth_capability(&self, computer: Id) -> bool {
        self.has_capability(computer, APP_AUTH_CAPABILITY)
    }

    /// Reads one background session's coding conversation from its Computer.
    ///
    /// A Computer that lacks the conversation capability answers `Ok(None)`
    /// without being sent a view it cannot render; a disconnected Computer
    /// cannot read its output and answers `Err`.
    pub async fn conversation(
        &self,
        computer: Id,
        bot: &str,
        owner_key: &str,
        session: &str,
    ) -> Result<Option<neha::coding_conversation::CodingConversationTurn>, String> {
        let Some(link) = self.link(computer) else {
            return Err(
                "this Computer is disconnected; it cannot read its output right now".to_owned(),
            );
        };
        if !link.has_capability(CODING_CONVERSATION_CAPABILITY) {
            return Ok(None);
        }
        let id = self.next_id();
        let answer = link
            .request(
                id,
                HostFrame::ProcessPeek {
                    id,
                    bot: bot.to_owned(),
                    session: session.to_owned(),
                    owner_key: owner_key.to_owned(),
                    view: neha_computer::ProcessReadView::Conversation,
                },
            )
            .await;
        match answer {
            Answer::ActionResult { result, .. } if result.status == ActionStatus::Succeeded => {
                let reply: neha_computer::ProcessReply = serde_json::from_str(&result.output.text)
                    .map_err(|error| {
                        format!("the Computer answered an invalid process reply: {error}")
                    })?;
                Ok(reply.conversation)
            }
            Answer::ActionResult { result, .. } => Err(format!(
                "the Computer could not read the conversation: {}",
                result.output.text
            )),
            Answer::Failed(message) => Err(message),
            Answer::Gone(message) => Err(format!(
                "the Computer disconnected before it could read the conversation: {message}"
            )),
            _ => Err(
                "the Computer answered a conversation request with an unexpected frame".to_owned(),
            ),
        }
    }

    /// Returns the access capabilities the Computer last declared.
    #[must_use]
    pub fn access_capabilities(&self, computer: Id) -> Option<AccessCapabilities> {
        self.access
            .lock()
            .expect("computer access lock")
            .get(&computer)
            .copied()
    }

    /// Returns the read allowlist the Computer last reported.
    ///
    /// `None` means the Computer reads the whole machine (an older daemon, or
    /// one that never declared an allowlist): the Space then asks no read card
    /// and the daemon's own fence decides.
    #[must_use]
    pub fn read_isolation(
        &self,
        computer: Id,
    ) -> Option<neha_computer::channel::ReadIsolationReport> {
        self.read_isolation
            .lock()
            .expect("computer read isolation lock")
            .get(&computer)
            .cloned()
    }

    /// Returns the path language the Computer last declared.
    #[must_use]
    pub fn path_style(&self, computer: Id) -> neha::folder::PathStyle {
        self.declared_path_style(computer).unwrap_or_default()
    }

    /// Returns the path language the Computer's handshake declared, when this
    /// Space process has seen one.
    #[must_use]
    pub fn declared_path_style(&self, computer: Id) -> Option<neha::folder::PathStyle> {
        self.access_capabilities(computer)
            .map(|access| access.path_style)
    }

    /// Returns whether the Computer last declared support for a run directory.
    #[must_use]
    pub fn supports_cwd(&self, computer: Id) -> bool {
        self.access_capabilities(computer)
            .is_some_and(|access| access.supports_cwd)
    }

    /// Returns the origin the Computer's daemon reaches the Space through.
    #[must_use]
    pub fn origin(&self, computer: Id) -> Option<String> {
        self.origins
            .lock()
            .expect("computer origins lock")
            .get(&computer)
            .cloned()
    }

    /// Returns the managed office Python interpreter a live Local Computer's
    /// greeting reported, when the Host accepts the path.
    ///
    /// Only a Local Computer's handshake stores one; a non-Local Computer, an
    /// older greeting without the field, and a disconnected or removed channel
    /// all return `None`.
    #[must_use]
    pub fn local_office_python(&self, computer: Id) -> Option<String> {
        self.link(computer).and_then(|link| link.office_python())
    }

    /// Returns the active `update_only` maintenance channel of one Computer.
    #[must_use]
    pub fn maintenance_link(&self, computer: Id) -> Option<Arc<MaintenanceLink>> {
        self.maintenance_links
            .lock()
            .expect("computer maintenance lock")
            .get(&computer)
            .cloned()
    }

    /// Registers a Local Computer's `update_only` maintenance channel.
    ///
    /// Replaces an older maintenance channel for the same Computer and closes
    /// it. Refuses with `None` while the Computer has an active working link:
    /// a maintenance connection must never evict a working channel.
    pub(crate) fn register_maintenance(
        &self,
        computer: Id,
        version: u32,
        metadata: HelloMetadata,
        frames: mpsc::Sender<HostFrame>,
    ) -> Option<Arc<MaintenanceLink>> {
        let links = self.links.lock().expect("computer links lock");
        if links.contains_key(&computer) {
            return None;
        }
        let link = Arc::new(MaintenanceLink::new(computer, version, metadata, frames));
        let previous = self
            .maintenance_links
            .lock()
            .expect("computer maintenance lock")
            .insert(computer, Arc::clone(&link));
        drop(links);
        if let Some(previous) = previous {
            previous.close();
        }
        // A live maintenance channel supersedes any older recorded refusal and
        // reconciles an in-flight update that restarted back onto this version.
        self.last_rejection
            .lock()
            .expect("computer rejection lock")
            .remove(&computer);
        self.reconcile_update_on_connect(
            computer,
            &update_required_info(&link.metadata, link.capabilities()),
        );
        self.notify_change(computer);
        Some(link)
    }

    /// Removes a maintenance channel when it is still the Computer's current
    /// one, and closes it.
    pub(crate) fn remove_maintenance(&self, link: &Arc<MaintenanceLink>) -> bool {
        let current = {
            let mut maintenance = self
                .maintenance_links
                .lock()
                .expect("computer maintenance lock");
            let current = maintenance
                .get(&link.computer)
                .is_some_and(|current| Arc::ptr_eq(current, link));
            if current {
                maintenance.remove(&link.computer);
            }
            current
        };
        if link.is_writer_stopped() {
            let mut stopping = self
                .stopping_maintenance
                .lock()
                .expect("computer stopping maintenance lock");
            if stopping
                .get(&link.computer)
                .is_some_and(|current| Arc::ptr_eq(current, link))
            {
                stopping.remove(&link.computer);
            }
        }
        link.close();
        if current {
            self.notify_change(link.computer);
        }
        current
    }

    /// Records why one Computer's handshake was refused and invalidates its
    /// views.
    ///
    /// A refusal from a stale or duplicate daemon must not overwrite a live
    /// working or maintenance channel for the same Computer. When no live
    /// channel exists, an unsettled remote update that reconnected into a
    /// handshake refusal is settled as failed so it does not stay updating
    /// until the reporting deadline.
    pub(crate) fn record_rejection(&self, computer: Id, rejection: ComputerRejection) {
        {
            let links = self.links.lock().expect("computer links lock");
            let maintenance = self
                .maintenance_links
                .lock()
                .expect("computer maintenance lock");
            if links.contains_key(&computer) || maintenance.contains_key(&computer) {
                return;
            }
            self.last_rejection
                .lock()
                .expect("computer rejection lock")
                .insert(computer, rejection);
            let mut updates = self.updates.lock().expect("computer updates lock");
            if let Some(tracked) = updates.get_mut(&computer)
                && !tracked.is_settled()
            {
                tracked.progress = ComputerUpdateProgress {
                    stage: UpdateStage::Failed,
                    progress_pct: None,
                    message: Some(
                        "the Computer reconnected with an unsupported channel version before the update finished"
                            .to_owned(),
                    ),
                };
            }
        }
        self.notify_change(computer);
    }

    /// Returns the update state one Computer's channel facts imply.
    ///
    /// A live working link reports whether it trails the Space; a maintenance
    /// link or a recorded refusal reports `UpdateRequired`, and a Computer
    /// newer than this Space reports `SpaceOutdated`. An offline Computer with
    /// no refusal has no state to show. The caller decides who may see the
    /// details.
    #[must_use]
    pub fn update_info(&self, computer: Id) -> Option<ComputerUpdateInfo> {
        let channel = if let Some(link) = self.link(computer) {
            Some(full_update_info(
                &link.metadata,
                link.channel_version(),
                link.capabilities(),
            ))
        } else if let Some(link) = self.maintenance_link(computer) {
            Some(update_required_info(&link.metadata, link.capabilities()))
        } else {
            self.last_rejection
                .lock()
                .expect("computer rejection lock")
                .get(&computer)
                .map(rejection_update_info)
        };
        // The update in flight or just ended overlays the channel's version
        // facts: a Computer replacing itself is updating, whatever version it
        // last greeted with, and a rollback or failure stays visible on the
        // version it came back as — or on no channel at all.
        let Some(tracked) = self.tracked_update(computer) else {
            return channel;
        };
        let mut info = channel.unwrap_or(ComputerUpdateInfo {
            status: ComputerUpdateStatus::UpdateAvailable,
            target_version: Some(tracked.target_version.clone()),
            target_build_id: tracked.target_build_id.clone(),
            capability: None,
            missing_capabilities: Vec::new(),
            progress: None,
        });
        if tracked.is_settled() {
            if matches!(
                tracked.progress.stage,
                UpdateStage::RolledBack | UpdateStage::Failed
            ) || tracked.handed_off
            {
                info.progress = Some(tracked.progress);
            }
        } else {
            info.status = ComputerUpdateStatus::Updating;
            info.target_version = Some(tracked.target_version.clone());
            info.target_build_id = tracked.target_build_id.clone();
            info.progress = Some(tracked.progress);
        }
        Some(info)
    }

    /// Claims the one push for a Computer that is currently blocked on an
    /// update, returning the target when this target was never announced.
    ///
    /// The notice is keyed by `(computer, target_version, target_build_id)`.
    /// A working channel that later comes online does not clear the key, so a
    /// Computer that falls back to the same target is not announced twice;
    /// revoking or deleting the Computer clears its keys.
    pub(crate) fn claim_update_notice(&self, computer: Id) -> Option<(String, Option<String>)> {
        let info = self.update_info(computer)?;
        if info.status != ComputerUpdateStatus::UpdateRequired {
            return None;
        }
        let target_version = info.target_version?;
        let target_build_id = info.target_build_id;
        let key = UpdateNoticeKey {
            computer,
            target_version: target_version.clone(),
            target_build_id: target_build_id.clone(),
        };
        if self
            .update_notices
            .lock()
            .expect("computer update notices lock")
            .claim(key)
        {
            Some((target_version, target_build_id))
        } else {
            None
        }
    }

    /// Releases a previously claimed update push key when delivery did not
    /// reach any live subscription.
    pub(crate) fn release_update_notice(
        &self,
        computer: Id,
        target_version: &str,
        target_build_id: Option<&str>,
    ) {
        let key = UpdateNoticeKey {
            computer,
            target_version: target_version.to_owned(),
            target_build_id: target_build_id.map(str::to_owned),
        };
        self.update_notices
            .lock()
            .expect("computer update notices lock")
            .release(&key);
    }

    /// Sends one remote update on the Computer's working or maintenance
    /// channel and starts tracking it.
    ///
    /// A working link carries the update when the Computer is online; a
    /// maintenance link carries it when the Computer is blocked on one. Both
    /// must speak the remote update protocol, since an older daemon could
    /// not decode the frame. The frame travels as a notice the channel must
    /// not drop: a Computer that stopped reading loses its channel instead of
    /// silently never hearing the update.
    pub(crate) fn dispatch_update(
        &self,
        computer: Id,
        frame: HostFrame,
    ) -> Result<(), UpdateDispatchRefusal> {
        let (request_id, target_version, target_build_id) = match &frame {
            HostFrame::ApplyUpdate {
                request_id,
                target_version,
                target_build_id,
                ..
            } => (
                request_id.clone(),
                target_version.clone(),
                target_build_id.clone(),
            ),
            _ => return Err(UpdateDispatchRefusal::NotAnUpdate),
        };
        // The capability is checked before anything leaves: a daemon that
        // could not decode the frame must never receive it.
        let (supports_update, send, desktop_app): (
            bool,
            Box<dyn FnOnce(HostFrame) -> bool + Send>,
            bool,
        ) = if let Some(link) = self.link(computer) {
            let desktop_app = matches!(
                link.metadata.update_capability,
                Some(ComputerUpdateCapability::DesktopApp)
            );
            (
                link.has_capability(REMOTE_UPDATE_CAPABILITY),
                Box::new(move |frame| link.notify_reliably(frame)),
                desktop_app,
            )
        } else if let Some(link) = self.maintenance_link(computer) {
            let desktop_app = matches!(
                link.metadata.update_capability,
                Some(ComputerUpdateCapability::DesktopApp)
            );
            (
                link.has_capability(REMOTE_UPDATE_CAPABILITY),
                Box::new(move |frame| link.notify(frame)),
                desktop_app,
            )
        } else {
            return Err(UpdateDispatchRefusal::Offline);
        };
        if !supports_update {
            return Err(UpdateDispatchRefusal::DaemonTooOld);
        }
        // Reserve the request before sending. The lock is the per-Computer CAS
        // that makes the status check in `apply_update` and this dispatch one
        // atomic decision, even when an owner command races Auto. A settled
        // trace may be replaced; a live one may not.
        let previous = {
            let mut updates = self.updates.lock().expect("computer updates lock");
            if updates
                .get(&computer)
                .is_some_and(|tracked| !tracked.is_settled())
            {
                return Err(UpdateDispatchRefusal::InFlight);
            }
            let now = Instant::now();
            updates.insert(
                computer,
                TrackedUpdate {
                    request_id: request_id.clone(),
                    target_version,
                    target_build_id,
                    started_at: now,
                    last_progress_at: now,
                    progress: ComputerUpdateProgress {
                        stage: UpdateStage::Queued,
                        progress_pct: None,
                        message: None,
                    },
                    desktop_app,
                    handed_off: false,
                },
            )
        };
        if !send(frame) {
            let mut updates = self.updates.lock().expect("computer updates lock");
            if updates
                .get(&computer)
                .is_some_and(|tracked| tracked.request_id == request_id)
            {
                if let Some(previous) = previous {
                    updates.insert(computer, previous);
                } else {
                    updates.remove(&computer);
                }
            }
            return Err(UpdateDispatchRefusal::Offline);
        }
        self.notify_change(computer);
        Ok(())
    }

    /// Records the stage a Computer reported for its update.
    ///
    /// A report for the tracked request moves it. A report for a request
    /// this Space is not tracking — one dispatched before a Space restart,
    /// or sent by hand from the CLI — is kept only when it says the update
    /// rolled back or failed, so the owner still learns why their machine is
    /// on its old version. Returns whether the Computer's view changed.
    pub(crate) fn report_update_progress(
        &self,
        computer: Id,
        request_id: &str,
        progress: ComputerUpdateProgress,
    ) -> bool {
        let mut updates = self.updates.lock().expect("computer updates lock");
        match updates.get_mut(&computer) {
            Some(tracked) if tracked.request_id == request_id => {
                let mut progress = progress;
                let handed_off = tracked.desktop_app && progress.stage == UpdateStage::Installing;
                if handed_off && progress.message.is_none() {
                    progress.message = Some(
                        "the update was handed to the Desktop shell; check the app for its outcome"
                            .to_owned(),
                    );
                }
                if tracked.progress == progress && tracked.handed_off == handed_off {
                    return false;
                }
                tracked.handed_off = handed_off;
                tracked.progress = progress;
                tracked.last_progress_at = Instant::now();
            }
            Some(_other) => return false,
            None => {
                if !matches!(
                    progress.stage,
                    UpdateStage::RolledBack | UpdateStage::Failed
                ) {
                    return false;
                }
                let (target_version, target_build_id) = space_target();
                updates.insert(
                    computer,
                    TrackedUpdate {
                        request_id: request_id.to_owned(),
                        target_version,
                        target_build_id,
                        started_at: Instant::now(),
                        last_progress_at: Instant::now(),
                        progress,
                        desktop_app: false,
                        handed_off: false,
                    },
                );
            }
        }
        drop(updates);
        self.notify_change(computer);
        true
    }

    /// The remote update a Computer is applying or last applied.
    ///
    /// Reading also settles an update whose daemon stopped reporting for
    /// [`UPDATE_REPORT_TIMEOUT`]. A temporary disconnect does not settle it:
    /// the engine may still be working through its bounded warmup, idle, and
    /// download path before it reconnects.
    pub(crate) fn tracked_update(&self, computer: Id) -> Option<TrackedUpdate> {
        let settled_now = {
            let mut updates = self.updates.lock().expect("computer updates lock");
            updates.get_mut(&computer).is_some_and(settle_if_timed_out)
        };
        if settled_now {
            self.notify_change(computer);
        }
        self.updates
            .lock()
            .expect("computer updates lock")
            .get(&computer)
            .cloned()
    }

    /// Settles every tracked update whose reporting deadline has passed and
    /// broadcasts view invalidations for each settled Computer.
    ///
    /// Called periodically by the scheduler so `Ask`-policy Computers also
    /// surface expired updates without waiting for a manual page refresh.
    pub(crate) fn sweep_update_timeouts(&self) {
        let settled: Vec<Id> = {
            let mut updates = self.updates.lock().expect("computer updates lock");
            updates
                .iter_mut()
                .filter_map(|(&computer, tracked)| settle_if_timed_out(tracked).then_some(computer))
                .collect()
        };
        for computer in settled {
            self.notify_change(computer);
        }
    }

    /// Reconciles a tracked update with the channel a Computer just opened.
    ///
    /// A Computer greeting at the target version finished its update, so the
    /// trace goes. One greeting at its old version after saying it was
    /// restarting came back as it was: that is a rollback, whether or not the
    /// daemon reports it, and the trace stays for its owner. One reconnecting
    /// before restarting aborted its channel-bound update task, so it settles
    /// as failed instead of waiting out the reporting deadline.
    fn reconcile_update_on_connect(&self, computer: Id, info: &ComputerUpdateInfo) {
        let mut updates = self.updates.lock().expect("computer updates lock");
        let Some(tracked) = updates.get_mut(&computer) else {
            return;
        };
        if info.status == ComputerUpdateStatus::UpToDate {
            updates.remove(&computer);
        } else if !tracked.is_settled() {
            if tracked.progress.stage == UpdateStage::Restarting {
                tracked.progress = ComputerUpdateProgress {
                    stage: UpdateStage::RolledBack,
                    progress_pct: None,
                    message: Some(
                        "the Computer reconnected on its previous version after restarting"
                            .to_owned(),
                    ),
                };
            } else {
                tracked.progress = ComputerUpdateProgress {
                    stage: UpdateStage::Failed,
                    progress_pct: None,
                    message: Some(
                        "the Computer reconnected before the update finished; nothing was replaced"
                            .to_owned(),
                    ),
                };
            }
        }
    }

    /// Registers a Computer's new channel, replacing one that still lingers.
    pub fn connect(
        &self,
        computer: Id,
        frames: mpsc::Sender<HostFrame>,
        access: AccessCapabilities,
    ) -> Arc<ComputerLink> {
        self.connect_with_origin(
            computer,
            frames,
            access,
            None,
            None,
            ScreenDeclaration::default(),
        )
    }

    /// Registers a Computer's new channel and the origin it reaches.
    ///
    /// The link records this Space's current channel version. A lower-level
    /// caller that names a version explicitly uses
    /// [`connect_with_version`](Self::connect_with_version).
    pub fn connect_with_origin(
        &self,
        computer: Id,
        frames: mpsc::Sender<HostFrame>,
        access: AccessCapabilities,
        origin: Option<String>,
        read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
        screen: ScreenDeclaration,
    ) -> Arc<ComputerLink> {
        self.connect_with_version(
            computer,
            frames,
            access,
            origin,
            read_isolation,
            screen,
            neha_computer::channel::CHANNEL_VERSION,
            None,
        )
    }

    /// Registers a Computer's new channel, the origin it reaches, and the
    /// channel version its Hello negotiated.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_version(
        &self,
        computer: Id,
        frames: mpsc::Sender<HostFrame>,
        access: AccessCapabilities,
        origin: Option<String>,
        read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
        screen: ScreenDeclaration,
        version: u32,
        connection: Option<String>,
    ) -> Arc<ComputerLink> {
        self.connect_with_hello(
            computer,
            frames,
            access,
            origin,
            read_isolation,
            screen,
            version,
            connection,
            HelloMetadata::default(),
        )
    }

    /// Registers a Computer's new working channel with the version metadata
    /// its Hello declared.
    ///
    /// A working channel supersedes any maintenance channel and clears a
    /// recorded refusal: the Computer is online and speaking this Space's
    /// protocol again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn connect_with_hello(
        &self,
        computer: Id,
        frames: mpsc::Sender<HostFrame>,
        access: AccessCapabilities,
        origin: Option<String>,
        read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
        screen: ScreenDeclaration,
        version: u32,
        connection: Option<String>,
        metadata: HelloMetadata,
    ) -> Arc<ComputerLink> {
        self.access
            .lock()
            .expect("computer access lock")
            .insert(computer, access);
        match origin {
            Some(origin) => {
                self.origins
                    .lock()
                    .expect("computer origins lock")
                    .insert(computer, origin);
            }
            None => {
                self.origins
                    .lock()
                    .expect("computer origins lock")
                    .remove(&computer);
            }
        }
        match read_isolation {
            Some(report) => {
                self.read_isolation
                    .lock()
                    .expect("computer read isolation lock")
                    .insert(computer, report);
            }
            None => {
                self.read_isolation
                    .lock()
                    .expect("computer read isolation lock")
                    .remove(&computer);
            }
        }
        let link = Arc::new(ComputerLink::new(
            computer,
            version,
            access.path_style,
            connection,
            frames,
            screen,
            Arc::clone(&self.next_id),
            Arc::clone(&self.frame_timeout_ms),
            metadata,
        ));
        let replaced = {
            let mut links = self.links.lock().expect("computer links lock");
            let replaced = links.insert(computer, Arc::clone(&link));
            // A working channel supersedes a maintenance channel. Remove it
            // while holding the registration lock so no maintenance connection
            // can register behind this one.
            let maintenance = self
                .maintenance_links
                .lock()
                .expect("computer maintenance lock")
                .remove(&computer);
            if let Some(maintenance) = maintenance {
                maintenance.close();
            }
            replaced
        };
        if let Some(replaced) = replaced {
            replaced.close();
        }
        // A working channel is no longer refused: its owner sees the live
        // status instead of the stale rejection.
        self.last_rejection
            .lock()
            .expect("computer rejection lock")
            .remove(&computer);
        self.reconcile_update_on_connect(
            computer,
            &full_update_info(&link.metadata, link.channel_version(), link.capabilities()),
        );
        self.notify_channel_change(computer);
        link
    }

    /// Removes a channel that stopped and fails its pending requests.
    ///
    /// Returns whether this link was the Computer's current one; a link a
    /// reconnect already replaced leaves the new one in place.
    pub fn disconnect(&self, link: &Arc<ComputerLink>) -> bool {
        let current = {
            let mut links = self.links.lock().expect("computer links lock");
            let current = links
                .get(&link.computer)
                .is_some_and(|current| Arc::ptr_eq(current, link));
            if current {
                links.remove(&link.computer);
            }
            current
        };
        link.close();
        link.set_office_python(None);
        if current {
            self.notify_channel_change(link.computer);
        }
        current
    }

    /// Holds channel registration still while a Computer is revoked.
    ///
    /// The guard carries the `revocations` rank, so a writer that takes it
    /// under the command plane's own order is checked like any other lock.
    pub(crate) async fn lock_revocations(&self) -> neha_record::locks::LockGuard<'_> {
        neha_record::locks::LockGuard::single(
            &self.revocations,
            neha_record::locks::Rank::Revocations,
        )
        .await
    }

    /// Removes cached handshake metadata for a forgotten or deleted Computer.
    ///
    /// Transient disconnects intentionally preserve these maps so an offline
    /// Local Computer retains its last declared capabilities and isolation
    /// report until it reconnects, is revoked, or is deleted.
    pub fn clear_metadata(&self, computer: Id) {
        self.access
            .lock()
            .expect("computer access lock")
            .remove(&computer);
        self.origins
            .lock()
            .expect("computer origins lock")
            .remove(&computer);
        self.read_isolation
            .lock()
            .expect("computer read isolation lock")
            .remove(&computer);
        // A removed Computer must not keep offering its managed interpreter.
        if let Some(link) = self.link(computer) {
            link.set_office_python(None);
        }
        // A revoked or deleted Computer must not keep a maintenance channel
        // or a stale refusal.
        if let Some(maintenance) = self
            .maintenance_links
            .lock()
            .expect("computer maintenance lock")
            .remove(&computer)
        {
            maintenance.close();
        }
        self.last_rejection
            .lock()
            .expect("computer rejection lock")
            .remove(&computer);
        self.update_notices
            .lock()
            .expect("computer update notices lock")
            .remove_computer(computer);
        self.updates
            .lock()
            .expect("computer updates lock")
            .remove(&computer);
    }

    /// Removes every channel and capability the Computer had.
    ///
    /// A revoked Computer owns no live link: its daemon is refused a new one,
    /// and this closes the one it still had so in-flight requests fail as
    /// unknown rather than succeed after the owner withdrew access. It waits
    /// for the writer to stop dispatching, so the revoke's answer is not sent
    /// while an Action can still leave the Space.
    pub async fn forget(&self, computer: Id) -> bool {
        self.close_channels(computer, true).await
    }

    /// Stops an Account's live writers without changing an offline pairing.
    pub(crate) async fn disconnect_channels(&self, computer: Id) -> bool {
        self.close_channels(computer, false).await
    }

    async fn close_channels(&self, computer: Id, forget_pairing: bool) -> bool {
        // Keep the link discoverable by Computer id while its writer stops, so
        // a retry after a timeout awaits the same completion instead of
        // finding an empty table and claiming shutdown succeeded.
        let link = {
            let mut stopping = self.stopping.lock().expect("computer stopping lock");
            stopping.retain(|_, entry| !*entry.writer_stopped.borrow());
            if let Some(link) = stopping.get(&computer).cloned() {
                Some(link)
            } else {
                let current = self
                    .links
                    .lock()
                    .expect("computer links lock")
                    .remove(&computer);
                if let Some(link) = current {
                    stopping.insert(computer, Arc::clone(&link));
                    Some(link)
                } else {
                    None
                }
            }
        };
        let maintenance = {
            let mut stopping = self
                .stopping_maintenance
                .lock()
                .expect("computer stopping maintenance lock");
            stopping.retain(|_, entry| !entry.is_writer_stopped());
            if let Some(link) = stopping.get(&computer).cloned() {
                Some(link)
            } else {
                let current = self
                    .maintenance_links
                    .lock()
                    .expect("computer maintenance lock")
                    .remove(&computer);
                if let Some(link) = current {
                    stopping.insert(computer, Arc::clone(&link));
                    Some(link)
                } else {
                    None
                }
            }
        };
        if !forget_pairing && link.is_none() && maintenance.is_none() {
            return true;
        }
        self.clear_metadata(computer);
        let mut all_stopped = true;
        let frame_timeout = self.frame_timeout();
        if let Some(maintenance) = maintenance {
            let mut stopped = maintenance.writer_stopped_signal();
            maintenance.close();
            if tokio::time::timeout(frame_timeout, stopped.wait_for(|stopped| *stopped))
                .await
                .is_err()
            {
                all_stopped = false;
            } else {
                self.stopping_maintenance
                    .lock()
                    .expect("computer stopping maintenance lock")
                    .remove(&computer);
            }
        }
        let Some(link) = link else {
            // A revoked or replaced credential has no live working channel to
            // close, but the Computer clients show did change. Tell subscribers
            // so their view is refreshed instead of keeping the old pairing.
            self.notify_change(computer);
            return all_stopped;
        };
        self.notify_channel_change(computer);
        let mut stopped = link.writer_stopped_signal();
        link.close();
        if tokio::time::timeout(frame_timeout, stopped.wait_for(|stopped| *stopped))
            .await
            .is_err()
        {
            // The writer may be wedged on a partial frame. Abort it; the
            // connection handler owns its join and marks completion only after
            // the writer is gone, so wait for that same completion.
            link.abort_writer();
            if tokio::time::timeout(frame_timeout, stopped.wait_for(|stopped| *stopped))
                .await
                .is_err()
            {
                return false;
            }
        }
        self.stopping
            .lock()
            .expect("computer stopping lock")
            .remove(&computer);

        all_stopped
    }

    /// Returns the id for the next request on any channel.
    pub fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Returns the Space-wide request counter a [`RemoteRuntime`] assigns from.
    ///
    /// [`RemoteRuntime`]: crate::remote::RemoteRuntime
    #[must_use]
    pub fn ids(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.next_id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use neha::id::Id;
    use neha_computer::channel::{
        CHANNEL_VERSION, ComputerMcpServerConfig, DeviceFrame, HostFrame,
        MAINTENANCE_PROTOCOL_MIN_VERSION, WirePicture,
    };
    use neha_computer::{Action, ActionStatus, ToolOutput};
    use tokio::sync::mpsc;

    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{
        AccessCapabilities, Answer, ComputerLink, ComputerLinks, ComputerRejection, FRAME_QUEUE,
        HelloMetadata, MAX_DOCUMENT_PICTURES, MAX_MCP_ERROR_BYTES, MAX_OFFICE_PYTHON_BYTES,
        MAX_UPDATE_NOTICES, OFFLINE, RequestAttempt, ScreenDeclaration, TrackedUpdate,
        UPDATE_REPORT_TIMEOUT, UpdateDispatchRefusal, UpdateNoticeKey, UpdateNotices, answer,
        bounded_mcp_error, workspace_path_style,
    };
    use neha_computer::{
        ComputerFeature, ComputerUpdateCapability, ComputerUpdateProgress, ComputerUpdateStatus,
        UpdateStage, UpdateUnavailableReason,
    };

    fn connected() -> (
        ComputerLinks,
        Id,
        Arc<ComputerLink>,
        mpsc::Receiver<HostFrame>,
    ) {
        let links = ComputerLinks::new();
        links.use_fast_timeouts_for_test();
        let computer = Id::new();
        let (frames, outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect(computer, frames, super::AccessCapabilities::SUPPORTED);

        (links, computer, link, outgoing)
    }

    #[test]
    fn an_offline_local_computer_reads_its_path_style_from_the_workspace() {
        assert_eq!(
            workspace_path_style(r"D:\work\ticketing"),
            neha::folder::PathStyle::Windows
        );
        assert_eq!(
            workspace_path_style("D:/work/ticketing"),
            neha::folder::PathStyle::Windows
        );
        assert_eq!(
            workspace_path_style(r"\\server\share"),
            neha::folder::PathStyle::Windows
        );
        assert_eq!(
            workspace_path_style("/home/ada/neha"),
            neha::folder::PathStyle::Posix
        );
        assert_eq!(workspace_path_style(""), neha::folder::PathStyle::Posix);

        let windows = AccessCapabilities::unsupported_for_workspace(r"D:\work\ticketing");
        assert_eq!(windows.path_style, neha::folder::PathStyle::Windows);
        assert!(!windows.grants, "unknown access stays unsupported");
        assert!(!windows.supports_cwd);
        let posix = AccessCapabilities::unsupported_for_workspace("/home/ada");
        assert_eq!(posix, AccessCapabilities::UNSUPPORTED);
    }

    #[test]
    fn a_link_records_the_path_style_its_handshake_declared() {
        let (_links, _computer, link, _outgoing) = connected();
        assert_eq!(link.path_style(), neha::folder::PathStyle::Posix);

        let links = ComputerLinks::new();
        let computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let windows = links.connect(
            computer,
            frames,
            AccessCapabilities {
                path_style: neha::folder::PathStyle::Windows,
                ..AccessCapabilities::SUPPORTED
            },
        );
        assert_eq!(windows.path_style(), neha::folder::PathStyle::Windows);
    }

    #[test]
    fn a_link_records_the_channel_version_it_negotiated() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        assert_eq!(
            links.channel_version(computer),
            None,
            "a Computer with no channel negotiates no version"
        );

        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let current = links.connect(computer, frames, super::AccessCapabilities::SUPPORTED);
        assert_eq!(
            current.channel_version(),
            neha_computer::channel::CHANNEL_VERSION
        );
        assert_eq!(
            links.channel_version(computer),
            Some(neha_computer::channel::CHANNEL_VERSION)
        );
    }

    #[test]
    fn an_answer_names_its_request_and_converts_the_wire_shape() {
        let (id, result) = answer(DeviceFrame::Result {
            id: 7,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("done"),
            picture: None,
            ui_preview: None,
        })
        .unwrap();
        assert_eq!(id, 7);
        match result {
            Answer::ActionResult {
                result, picture, ..
            } => {
                assert_eq!(result.status, ActionStatus::Succeeded);
                assert_eq!(result.output.text, "done");
                assert!(result.error.is_none());
                assert!(picture.is_none());
            }
            other => panic!("expected an action result, got {other:?}"),
        }

        // A picture travels with the result that carried it, decoded from the
        // wire's base64 into the bytes the loop reads.
        let (_, with_picture) = answer(DeviceFrame::Result {
            id: 11,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 1280x800 (4 bytes)"),
            picture: Some(WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: URL_SAFE_NO_PAD.encode([0xff, 0xd8, 0xff, 0xd9]),
                width: 1280,
                height: 800,
                display_width: 1280,
                display_height: 800,
            }),
            ui_preview: None,
        })
        .unwrap();
        match with_picture {
            Answer::ActionResult {
                result, picture, ..
            } => {
                assert_eq!(result.status, ActionStatus::Succeeded);
                let picture = picture.expect("the result carried a picture");
                assert_eq!(picture.media_type, "image/jpeg");
                assert_eq!(picture.bytes, [0xff, 0xd8, 0xff, 0xd9]);
                assert_eq!(picture.width, 1280);
            }
            other => panic!("expected an action result, got {other:?}"),
        }

        let (_, failed) = answer(DeviceFrame::Result {
            id: 8,
            status: ActionStatus::Failed,
            output: ToolOutput::full("the Computer refused"),
            picture: None,
            ui_preview: None,
        })
        .unwrap();
        assert!(
            matches!(failed, Answer::ActionResult { result, .. } if result.error.as_deref() == Some("the Computer refused"))
        );

        let bytes = URL_SAFE_NO_PAD.encode([0_u8, 1, 2, 255]);
        let (_, bytes_answer) = answer(DeviceFrame::Bytes { id: 9, bytes }).unwrap();
        assert!(matches!(bytes_answer, Answer::Bytes(value) if value == [0, 1, 2, 255]));

        let (_, failure) = answer(DeviceFrame::Failed {
            id: 10,
            message: "the Computer refused".to_owned(),
        })
        .unwrap();
        assert!(matches!(failure, Answer::Failed(message) if message == "the Computer refused"));

        let (_, size) = answer(DeviceFrame::ScreenGeometryApplied {
            id: 12,
            error: None,
        })
        .unwrap();
        assert!(
            matches!(size, Answer::ScreenGeometryApplied { error: None }),
            "a successful size answer names the request: {size:?}"
        );
        let (_, refused) = answer(DeviceFrame::ScreenGeometryApplied {
            id: 13,
            error: Some("the X server refused it".to_owned()),
        })
        .unwrap();
        assert!(
            matches!(refused, Answer::ScreenGeometryApplied { error: Some(reason) } if reason == "the X server refused it")
        );

        assert!(answer(DeviceFrame::Pong).is_none());
    }

    #[test]
    fn a_document_result_above_the_picture_bound_is_refused_whole() {
        fn wire_picture() -> WirePicture {
            WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: URL_SAFE_NO_PAD.encode([0xff, 0xd8, 0xff, 0xd9]),
                width: 2,
                height: 2,
                display_width: 2,
                display_height: 2,
            }
        }
        // At the bound every picture decodes, in page order.
        let (_, bounded) = answer(DeviceFrame::DocumentResult {
            id: 21,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("rendered 8 pages"),
            pictures: (0..MAX_DOCUMENT_PICTURES).map(|_| wire_picture()).collect(),
        })
        .unwrap();
        match bounded {
            Answer::DocumentResult { result, pictures } => {
                assert_eq!(result.status, ActionStatus::Succeeded);
                assert_eq!(pictures.len(), MAX_DOCUMENT_PICTURES);
                assert_eq!(pictures[7].bytes, [0xff, 0xd8, 0xff, 0xd9]);
            }
            other => panic!("expected a document result, got {other:?}"),
        }
        // One page more refuses the whole frame: no picture is decoded and
        // the request fails with the count the Computer sent.
        let (id, refused) = answer(DeviceFrame::DocumentResult {
            id: 22,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("rendered 9 pages"),
            pictures: (0..=MAX_DOCUMENT_PICTURES)
                .map(|_| wire_picture())
                .collect(),
        })
        .unwrap();
        assert_eq!(id, 22);
        assert!(
            matches!(refused, Answer::Failed(ref message) if message.contains("9") && message.contains("at most 8")),
            "an oversized document result fails its request: {refused:?}"
        );
    }

    #[tokio::test]
    async fn an_action_goes_out_and_its_answer_resolves_it() {
        let (links, computer, link, mut outgoing) = connected();
        let bot = Id::new();
        assert!(links.online(computer));

        let sent = tokio::spawn({
            let link = Arc::clone(&link);
            async move {
                link.act(
                    1,
                    bot,
                    Action::Shell {
                        command: "pwd".to_owned(),
                    },
                    None,
                    &neha_computer::channel::AccessFrame::default(),
                    &[],
                )
                .await
            }
        });
        let frame = outgoing.recv().await.unwrap();
        assert_eq!(
            frame,
            HostFrame::Action {
                working_dir_fallback: false,
                id: 1,
                bot: bot.to_string(),
                action: neha_computer::channel::WireAction::Shell {
                    command: "pwd".to_owned(),
                },
                working_dir: None,
                access: Default::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                bot_folder: None,
                ensure_shared: false,

                workspace: None,
            }
        );

        link.deliver(
            1,
            Answer::ActionResult {
                result: neha_computer::ActionResult::succeeded(ToolOutput::full("/bot")),
                picture: None,
                ui_preview: None,
            },
        );
        assert!(matches!(
            sent.await.unwrap(),
            Answer::ActionResult { result, .. } if result.output.text == "/bot"
        ));
    }

    #[tokio::test]
    async fn reads_and_writes_name_their_bot_and_encode_bytes() {
        let (_links, _computer, link, mut outgoing) = connected();
        let bot = Id::new();
        let access = neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: true,
            write_roots: vec!["/data/shared".to_owned()],
            read_roots: Vec::new(),
        };
        let reader = tokio::spawn({
            let link = Arc::clone(&link);
            let access = access.clone();
            async move { link.read(2, bot, "notes.txt", None, false, &access).await }
        });
        assert_eq!(
            outgoing.recv().await.unwrap(),
            HostFrame::Read {
                id: 2,
                bot: bot.to_string(),
                path: "notes.txt".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: access.clone(),

                bot_folder: None,

                workspace: None,
            }
        );
        link.deliver(2, Answer::Bytes(b"hello".to_vec()));
        assert!(matches!(reader.await.unwrap(), Answer::Bytes(bytes) if bytes == b"hello"));

        let writer = tokio::spawn({
            let link = Arc::clone(&link);
            let access = access.clone();
            async move {
                link.write(3, bot, "out.bin", b"hello".to_vec(), None, false, &access)
                    .await
            }
        });
        assert_eq!(
            outgoing.recv().await.unwrap(),
            HostFrame::Write {
                id: 3,
                bot: bot.to_string(),
                path: "out.bin".to_owned(),
                bytes: URL_SAFE_NO_PAD.encode(b"hello"),
                working_dir: None,
                working_dir_fallback: false,
                access,

                bot_folder: None,

                workspace: None,
            }
        );
        link.deliver(3, Answer::Bytes(Vec::new()));
        assert!(matches!(writer.await.unwrap(), Answer::Bytes(bytes) if bytes.is_empty()));
    }

    #[tokio::test]
    async fn a_disconnect_marks_the_computer_offline_and_fails_pending_requests() {
        let (links, computer, link, _outgoing) = connected();
        let waiting = tokio::spawn({
            let link = Arc::clone(&link);
            async move {
                link.read(
                    4,
                    Id::new(),
                    "/etc/hostname",
                    None,
                    false,
                    &Default::default(),
                )
                .await
            }
        });
        tokio::task::yield_now().await;

        assert!(links.disconnect(&link));
        assert!(!links.online(computer));
        assert!(matches!(waiting.await.unwrap(), Answer::Gone(message) if message == OFFLINE));
        assert!(
            matches!(
                link
                    .act(
                        5,
                        Id::new(),
                        Action::Shell { command: "true".to_owned() },
                        None,
                        &neha_computer::channel::AccessFrame::default(),
                        &[],
                    )
                    .await,
                Answer::Gone(message) if message == OFFLINE
            ),
            "a closed channel refuses new requests"
        );
    }

    #[tokio::test]
    async fn a_reconnect_replaces_the_old_channel_and_fails_its_work() {
        let (links, computer, old, _old_outgoing) = connected();
        let signal = old.closed_signal();
        let waiting = tokio::spawn({
            let old = Arc::clone(&old);
            async move {
                old.read(
                    4,
                    Id::new(),
                    "/etc/hostname",
                    None,
                    false,
                    &Default::default(),
                )
                .await
            }
        });
        tokio::task::yield_now().await;

        let (frames, _new_outgoing) = mpsc::channel(FRAME_QUEUE);
        let new = links.connect(
            computer,
            frames,
            super::AccessCapabilities {
                grants: false,
                full_access: false,
                supports_cwd: false,
                path_style: Default::default(),
                sandboxed: true,
            },
        );

        assert!(old.is_closed());
        assert!(*signal.borrow(), "the old handler is told to stop reading");
        assert!(matches!(
            waiting.await.unwrap(),
            Answer::Gone(message) if message == OFFLINE
        ));
        assert!(
            !links.disconnect(&old),
            "the old channel no longer speaks for the Computer"
        );
        assert!(links.online(computer));
        assert!(matches!(
            links.link(computer),
            Some(link) if Arc::ptr_eq(&link, &new)
        ));
        assert_eq!(
            links.access_capabilities(computer),
            Some(super::AccessCapabilities {
                grants: false,
                full_access: false,
                supports_cwd: false,
                path_style: Default::default(),
                sandboxed: true,
            }),
            "the reconnect replaced what the Computer declared"
        );
    }

    #[test]
    fn a_disconnected_computer_keeps_the_access_it_declared() {
        let (links, computer, link, _outgoing) = connected();
        assert!(links.disconnect(&link));
        assert!(!links.online(computer));
        assert_eq!(
            links.access_capabilities(computer),
            Some(super::AccessCapabilities::SUPPORTED),
            "an offline Computer still answers for its runtime"
        );
    }

    #[tokio::test]
    async fn a_control_notice_a_full_queue_cannot_take_closes_the_channel() {
        let (_links, _computer, link, _outgoing) = connected();
        // Nobody reads the queue, so it fills at its capacity.
        for _ in 0..FRAME_QUEUE {
            assert!(link.notify(super::HostFrame::Ping), "the queue has room");
        }
        assert!(
            !link.notify_control(super::HostFrame::Ping),
            "a notice the queue cannot take is not reported as sent"
        );
        assert!(
            link.is_closed(),
            "the channel closes so the reconnect restates the control state"
        );
    }

    /// A Run's end tells the Computer to stop its sessions by (bot, run). If
    /// the bounded queue cannot take that notice, the channel must close: the
    /// Computer ends every session on disconnect, so the Run cannot outlive
    /// its Computer's belief about it.
    #[tokio::test]
    async fn a_run_end_notice_a_full_queue_cannot_take_closes_the_channel() {
        let (_links, _computer, link, _outgoing) = connected();
        for _ in 0..FRAME_QUEUE {
            assert!(link.notify(super::HostFrame::Ping), "the queue has room");
        }
        assert!(
            !link.notify_reliably(super::HostFrame::ProcessStopRun {
                bot: Id::new().to_string(),
                run: Id::new().to_string(),
            }),
            "a lost end notice is not reported as sent"
        );
        assert!(
            link.is_closed(),
            "the channel closes so the Computer ends the sessions it started"
        );
    }

    /// A Cancel is not dropped when the queue is full: the caller of that
    /// request has stopped waiting, so the channel closes and the Computer
    /// ends the request with everything else it runs for this channel.
    #[tokio::test]
    async fn a_cancel_a_full_queue_cannot_take_closes_the_channel() {
        let (_links, _computer, link, _outgoing) = connected();
        let waiting = tokio::spawn({
            let link = Arc::clone(&link);
            async move {
                link.read(
                    4,
                    Id::new(),
                    "/etc/hostname",
                    None,
                    false,
                    &Default::default(),
                )
                .await
            }
        });
        tokio::task::yield_now().await;
        // The request's frame holds one place and nobody drains the queue, so
        // it is full once the pings fill the rest.
        for _ in 0..FRAME_QUEUE - 1 {
            assert!(link.notify(super::HostFrame::Ping), "the queue has room");
        }
        link.cancel(4);
        assert!(
            link.is_closed(),
            "a Cancel the queue cannot take is not reported as sent"
        );
        assert!(matches!(waiting.await.unwrap(), Answer::Gone(_)));
    }

    #[tokio::test]
    async fn a_full_send_queue_fails_requests_and_closes_the_link() {
        let (_links, _computer, link, mut outgoing) = connected();
        let bot = Id::new();

        // Nobody reads the queue in this test, so the writer's channel fills at
        // its capacity and the request past it cannot enter before its
        // deadline. Closing the link then fails every request still waiting.
        let requests: Vec<_> = (1..=FRAME_QUEUE as u64 + 1)
            .map(|id| {
                let link = Arc::clone(&link);
                async move {
                    link.act(
                        id,
                        bot,
                        Action::Shell {
                            command: format!("sleep {id}"),
                        },
                        None,
                        &neha_computer::channel::AccessFrame::default(),
                        &[],
                    )
                    .await
                }
            })
            .collect();
        let answers = futures_util::future::join_all(requests).await;

        assert!(
            link.is_closed(),
            "a frame past the deadline closes the link"
        );
        assert!(
            answers
                .iter()
                .all(|answer| matches!(answer, Answer::Gone(_))),
            "every request that was waiting fails when the link closes"
        );
        let mut queued = 0;
        while outgoing.try_recv().is_ok() {
            queued += 1;
        }
        assert_eq!(
            queued, FRAME_QUEUE,
            "the send queue never grows past its capacity"
        );
    }

    /// A request's last check runs again once its frame has room in the
    /// queue, with nothing awaiting between that check and the queue. A
    /// refusal after the wait enters nothing.
    #[tokio::test]
    async fn an_authorized_request_checks_again_once_it_has_queue_room() {
        let (_links, _computer, link, mut outgoing) = connected();
        // Nobody drains the queue, so it is full before the request.
        for _ in 0..FRAME_QUEUE {
            assert!(link.notify(super::HostFrame::Ping), "the queue has room");
        }
        let allowed = Arc::new(AtomicBool::new(true));
        let request = tokio::spawn({
            let link = Arc::clone(&link);
            let allowed = Arc::clone(&allowed);
            async move {
                link.request_authorized(
                    5,
                    super::HostFrame::ProcessList {
                        id: 5,
                        bot: Id::new().to_string(),
                        run: Id::new().to_string(),
                        owner_key: None,
                        include_all_background: false,
                    },
                    move || (!allowed.load(Ordering::SeqCst)).then(|| "revoked".to_owned()),
                )
                .await
            }
        });
        tokio::task::yield_now().await;
        assert_eq!(
            link.pending_actions(),
            1,
            "the request waits for room in the queue"
        );
        // The authorization is withdrawn while the frame has no room.
        allowed.store(false, Ordering::SeqCst);
        // One place opens: the waiting request takes it and has its last word.
        assert!(matches!(outgoing.recv().await, Some(HostFrame::Ping)));
        // Nothing answers a frame that should not have left: a timeout keeps
        // a leaked frame from hanging the test.
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), request)
            .await
            .expect("the request is refused once it has room")
            .unwrap();
        assert!(
            matches!(
                answer,
                RequestAttempt::Answered(Answer::Failed(ref message)) if message == "revoked"
            ),
            "the frame did not leave: {answer:?}"
        );
        // The refused frame never entered the queue: only the pings remain.
        let mut queued = 0;
        while let Ok(frame) = outgoing.try_recv() {
            assert_eq!(frame, HostFrame::Ping, "a refused frame is not queued");
            queued += 1;
        }
        assert_eq!(queued, FRAME_QUEUE - 1, "the frame took no place");
        assert_eq!(
            link.pending_actions(),
            0,
            "the refused request is forgotten"
        );
        assert!(!link.is_closed(), "a refusal is not a broken channel");
    }

    #[tokio::test]
    async fn a_request_refused_before_its_frame_left_reports_it_never_sent() {
        let (_links, _computer, link, mut outgoing) = connected();
        link.close();
        let attempt = link
            .request_authorized(6, super::HostFrame::Ping, || Some("revoked".to_owned()))
            .await;
        assert!(
            matches!(attempt, RequestAttempt::NotSentClosed),
            "a closed channel refuses before anything is queued: {attempt:?}"
        );
        assert!(outgoing.try_recv().is_err(), "nothing entered the queue");
        assert_eq!(link.pending_actions(), 0);
    }

    #[tokio::test]
    async fn a_request_closed_while_it_waited_for_room_reports_it_never_sent() {
        let (_links, _computer, link, mut outgoing) = connected();
        // Nobody drains the queue, so it is full before the request.
        for _ in 0..FRAME_QUEUE {
            assert!(link.notify(super::HostFrame::Ping), "the queue has room");
        }
        let request = tokio::spawn({
            let link = Arc::clone(&link);
            async move {
                link.request_authorized(7, super::HostFrame::Ping, || None)
                    .await
            }
        });
        tokio::task::yield_now().await;
        assert_eq!(link.pending_actions(), 1, "the request waits for room");
        // The channel closes while the frame still has no room.
        link.close();
        // One place opens, and the frame that never left does not take it.
        assert!(matches!(outgoing.recv().await, Some(HostFrame::Ping)));
        let attempt = tokio::time::timeout(std::time::Duration::from_secs(5), request)
            .await
            .expect("a closed channel ends the wait")
            .unwrap();
        assert!(
            matches!(attempt, RequestAttempt::NotSentClosed),
            "the waiting frame never entered the queue: {attempt:?}"
        );
        let mut queued = 0;
        while outgoing.try_recv().is_ok() {
            queued += 1;
        }
        assert_eq!(queued, FRAME_QUEUE - 1, "the closed channel took no frame");
        assert_eq!(link.pending_actions(), 0, "the request is forgotten");
    }

    #[tokio::test]
    async fn a_request_whose_writer_went_away_reports_it_never_sent() {
        let (_links, _computer, link, outgoing) = connected();
        // Nobody drains the queue, so it is full before the request.
        for _ in 0..FRAME_QUEUE {
            assert!(link.notify(super::HostFrame::Ping), "the queue has room");
        }
        let request = tokio::spawn({
            let link = Arc::clone(&link);
            async move {
                link.request_authorized(8, super::HostFrame::Ping, || None)
                    .await
            }
        });
        tokio::task::yield_now().await;
        assert_eq!(link.pending_actions(), 1, "the request waits for room");
        // The socket writer ends and drops its receiving half, which is how a
        // real disconnect wakes a reservation that never got room.
        drop(outgoing);
        let attempt = tokio::time::timeout(std::time::Duration::from_secs(5), request)
            .await
            .expect("a writer that went away ends the wait")
            .unwrap();
        assert!(
            matches!(attempt, RequestAttempt::NotSentClosed),
            "the frame never entered a queue: {attempt:?}"
        );
        assert!(
            link.is_closed(),
            "a channel whose writer went away is closed, so no rebind reuses it"
        );
        assert_eq!(link.pending_actions(), 0, "the request is forgotten");
    }

    #[tokio::test]
    async fn disconnect_preserves_metadata_while_forget_and_clear_metadata_reclaim_read_isolation()
    {
        let links = ComputerLinks::default();
        let computer = Id::new();
        let report = neha_computer::channel::ReadIsolationReport {
            workspace: Some("/workspace".to_owned()),
            ..Default::default()
        };

        let (frames, _rx) = mpsc::channel(4);
        let link = links.connect_with_origin(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            Some("https://space.example".to_owned()),
            Some(report.clone()),
            ScreenDeclaration::default(),
        );
        assert_eq!(
            links.origin(computer).as_deref(),
            Some("https://space.example")
        );
        assert_eq!(links.read_isolation(computer), Some(report.clone()));
        assert!(links.access_capabilities(computer).is_some());

        // Transient disconnect must keep access, origin, and read_isolation for offline Computers.
        assert!(links.disconnect(&link));
        assert_eq!(
            links.origin(computer).as_deref(),
            Some("https://space.example")
        );
        assert_eq!(links.read_isolation(computer), Some(report.clone()));
        assert!(links.access_capabilities(computer).is_some());

        // Revoking via forget clears all three metadata maps.
        assert!(links.forget(computer).await);
        assert!(links.origin(computer).is_none());
        assert!(links.read_isolation(computer).is_none());
        assert!(links.access_capabilities(computer).is_none());

        // Explicit clear_metadata (used by computer_delete) clears all three too.
        let (frames, _rx) = mpsc::channel(4);
        let _link = links.connect_with_origin(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            Some("https://space.example".to_owned()),
            Some(report),
            ScreenDeclaration::default(),
        );
        links.clear_metadata(computer);
        assert!(links.origin(computer).is_none());
        assert!(links.read_isolation(computer).is_none());
        assert!(links.access_capabilities(computer).is_none());
    }

    #[test]
    fn app_handle_cache_resolves_live_targets_per_bot() {
        use serde_json::json;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

        links.record_app_windows(
            computer,
            bot,
            &json!([
                {
                    "app": "app-1",
                    "window_id": "w1",
                    "title": "Inbox",
                    "app_name": "Notes",
                    "bundle_id": "com.apple.Notes"
                },
                {
                    "app": "app-2",
                    "id": "w2",
                    "title": "Terminal",
                    "name": "Terminal"
                }
            ])
            .to_string(),
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w1  snapshot: obs-1\n- @obs-1:e4 AXButton \"Save\"",
        );

        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-1"}))
            .expect("a known application resolves");
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.canonical_app_id, "com.apple.notes");
        assert_eq!(target.window_title, None);
        assert!(!target.has_activate);

        let target = links
            .resolve_app_target(computer, bot, &json!({"window": "w1"}))
            .expect("a known window resolves");
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));

        let target = links
            .resolve_app_target(
                computer,
                bot,
                &json!({
                    "actions": [
                        {"kind": "click", "target": "@obs-1:e4"},
                        {"kind": "activate"}
                    ]
                }),
            )
            .expect("an observation target resolves");
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));
        assert!(target.has_activate);

        // A name-only identity derives its canonical id from the display name.
        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-2"}))
            .expect("a name-only application resolves");
        assert_eq!(target.app_name, "Terminal");
        assert_eq!(target.canonical_app_id, "name:terminal");

        // Another Bot cannot resolve this Bot's handles, and an unknown handle
        // answers `None` instead of leaking the handle itself.
        assert!(
            links
                .resolve_app_target(computer, other_bot, &json!({"app": "app-1"}))
                .is_none()
        );
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"app": "app-9"}))
                .is_none()
        );
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"actions": [{"kind": "click"}]}))
                .is_none()
        );

        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-1", "window": "w1"}))
            .unwrap();
        let rendered = format!("{target:?}");
        for leaked in ["app-1", "w1", "obs-1"] {
            assert!(
                !rendered.contains(leaked),
                "{leaked} leaked into {rendered}"
            );
        }
    }

    #[test]
    fn normalized_app_commands_resolve_their_real_target_and_activation() {
        use neha::computer::{AppAction, ScreenCommand, SecretText};
        use serde_json::json;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
        links.record_app_windows(
            computer,
            bot,
            &json!([{
                "app": "app-1",
                "window_id": "w1",
                "title": "Inbox",
                "app_name": "Notes",
                "bundle_id": "com.apple.Notes",
            }])
            .to_string(),
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w1  snapshot: obs-1\n- @obs-1:e4 AXButton \"Save\"",
        );

        let observe = link
            .resolve_command_target(
                bot,
                &ScreenCommand::AppObserve {
                    app: Some("app-1".to_owned()),
                    window: None,
                    query: None,
                    show_diff: false,
                    include_menus: false,
                    screenshot: false,
                    preview: false,
                    max_elements: None,
                    authorized_app_id: None,
                },
            )
            .expect("an observe command resolves its application");
        assert_eq!(observe.canonical_app_id, "com.apple.notes");
        assert!(!observe.has_activate);

        let activate = link
            .resolve_command_target(
                bot,
                &ScreenCommand::AppAct {
                    app: Some("app-1".to_owned()),
                    window: None,
                    action: AppAction::Activate,
                    authorized_app_id: None,
                    allow_foreground: false,
                    preview: false,
                },
            )
            .expect("an activation command resolves its observation target");
        assert_eq!(activate.canonical_app_id, "com.apple.notes");
        assert!(activate.has_activate);

        let secret = link
            .resolve_command_target(
                bot,
                &ScreenCommand::AppTypeSecret {
                    target: "@obs-1:e4".to_owned(),
                    text: SecretText::from("secret"),
                    authorized_app_id: None,
                },
            )
            .expect("a secret command resolves its observation target");
        assert_eq!(secret.canonical_app_id, "com.apple.notes");
        assert!(!secret.has_activate);
    }

    #[test]
    fn app_windows_prefers_the_reported_canonical_identity_and_keeps_the_old_derivation() {
        use serde_json::json;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

        links.record_app_windows(
            computer,
            bot,
            &json!([
                {
                    "app": "app-1",
                    "window_id": "w1",
                    "title": "Vault",
                    "app_name": "1Password",
                    "bundle_id": "com.1password.1password",
                    "canonical_app_id": "1password"
                },
                {
                    "app": "app-2",
                    "window_id": "w2",
                    "title": "Notes",
                    "app_name": "Notes",
                    "bundle_id": "com.apple.Notes"
                }
            ])
            .to_string(),
        );
        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-1"}))
            .expect("the explicit canonical identity resolves");
        assert_eq!(target.app_name, "1Password");
        assert_eq!(target.canonical_app_id, "1password");
        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-2"}))
            .expect("an older daemon's record still resolves");
        assert_eq!(target.canonical_app_id, "com.apple.notes");

        // A blank explicit field falls back to the old derivation too.
        links.record_app_windows(
            computer,
            bot,
            &json!([{
                "app": "app-3",
                "window_id": "w3",
                "title": "Terminal",
                "app_name": "Terminal",
                "canonical_app_id": "   "
            }])
            .to_string(),
        );
        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-3"}))
            .unwrap();
        assert_eq!(target.canonical_app_id, "name:terminal");
    }

    #[test]
    fn app_auth_capability_requires_channel_32_or_explicit_advertisement() {
        let links = ComputerLinks::new();
        let old = Id::new();
        let (_link, _outgoing) = connect_full(&links, old, 31, HelloMetadata::default());
        assert!(!links.has_app_auth_capability(old));
        let current = Id::new();
        let (_link, _outgoing) = connect_full(&links, current, 32, HelloMetadata::default());
        assert!(links.has_app_auth_capability(current));
        assert!(
            !links.has_app_auth_capability(Id::new()),
            "an offline Computer has no capability"
        );
    }

    #[test]
    fn app_observe_headers_parse_legacy_forms_and_keep_known_titles() {
        use serde_json::json;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

        links.record_app_windows(
            computer,
            bot,
            &json!([{
                "app": "app-1",
                "window_id": "w1",
                "title": "Inbox",
                "app_name": "Notes",
                "bundleId": "com.apple.Notes"
            }])
            .to_string(),
        );
        // An older daemon omits the parenthesized name; the known window title
        // and bundle id survive.
        links.record_app_observe(computer, bot, "app: app-1  window: w1  snapshot: obs-1\n");
        let target = links
            .resolve_app_target(
                computer,
                bot,
                &json!({"actions": [{"target": "@obs-1:e1"}]}),
            )
            .expect("the observation resolves through its application ref");
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.canonical_app_id, "com.apple.notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));

        // A name in parentheses fills an application the window list missed,
        // and an application-wide observation carries no window title.
        links.record_app_observe(
            computer,
            bot,
            "app: app-3 (Safari)  window: application-wide  snapshot: obs-2\n",
        );
        let target = links
            .resolve_app_target(computer, bot, &json!({"app": "app-3"}))
            .unwrap();
        assert_eq!(target.app_name, "Safari");
        assert_eq!(target.canonical_app_id, "name:safari");
        assert_eq!(target.window_title, None);
        let target = links
            .resolve_app_target(
                computer,
                bot,
                &json!({"actions": [{"target": "@obs-2:e7"}]}),
            )
            .unwrap();
        assert_eq!(target.app_name, "Safari");
        assert_eq!(target.window_title, None);

        // The legacy driver writes `app: legacy`; an unknown window stays
        // unresolved rather than inventing a display name from a handle.
        links.record_app_observe(computer, bot, "app: legacy  window: w2  snapshot: obs-3\n");
        assert!(
            links
                .resolve_app_target(
                    computer,
                    bot,
                    &json!({"actions": [{"target": "@obs-3:e1"}]})
                )
                .is_none(),
            "an unknown legacy application never invents a display name"
        );
        // A window the window list reported still names the legacy app.
        links.record_app_windows(
            computer,
            bot,
            &json!([{
                "app": "Notepad",
                "window_id": "w9",
                "title": "Notes",
                "app_name": "Notepad"
            }])
            .to_string(),
        );
        links.record_app_observe(computer, bot, "app: legacy  window: w9  snapshot: obs-4\n");
        let target = links
            .resolve_app_target(
                computer,
                bot,
                &json!({"actions": [{"target": "@obs-4:e1"}]}),
            )
            .expect("the known window names the legacy application");
        assert_eq!(target.app_name, "Notepad");
        assert_eq!(target.window_title.as_deref(), Some("Notes"));
        let target = links
            .resolve_app_target(computer, bot, &json!({"window": "w9"}))
            .unwrap();
        assert_eq!(target.app_name, "Notepad");
        assert_eq!(target.window_title.as_deref(), Some("Notes"));
    }

    #[test]
    fn app_target_resolution_requires_one_consistent_application() {
        use serde_json::json;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

        links.record_app_windows(
            computer,
            bot,
            &json!([
                {"app": "app-1", "window_id": "w1", "title": "Inbox", "app_name": "Notes"},
                {"app": "app-1", "window_id": "w2", "title": "Drafts", "app_name": "Notes"},
                {"app": "app-1", "window_id": "w4", "title": "Inbox", "app_name": "Notes"},
                {"app": "app-1", "window_id": "w5", "title": "", "app_name": "Notes"},
                {"app": "app-2", "window_id": "w3", "title": "Shell", "app_name": "Terminal"}
            ])
            .to_string(),
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w1  snapshot: obs-1\n",
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w2  snapshot: obs-2\n",
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-2 (Terminal)  window: w3  snapshot: obs-3\n",
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w4  snapshot: obs-4\n",
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w5  snapshot: obs-5\n",
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: application-wide  snapshot: obs-6\n",
        );
        let resolve =
            |arguments: serde_json::Value| links.resolve_app_target(computer, bot, &arguments);

        // Direct app/window references resolve when they agree.
        let target = resolve(json!({"app": "app-1", "window": "w1"})).unwrap();
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));

        // Same application, several windows with different titles: the
        // application is safe to name, the title is not.
        let target = resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "click", "target": "@obs-2:e1"}
            ]
        }))
        .expect("one application resolves");
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title, None);

        // A known title beside an unknown one is inconsistent too.
        let target = resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "click", "target": "@obs-5:e1"}
            ]
        }))
        .unwrap();
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title, None);

        // Same application, same window repeated: the title stays.
        let target = resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "type", "target": "@obs-1:e2", "text": "secret"}
            ]
        }))
        .unwrap();
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));

        // Same application, different windows that share a title: the title
        // is consistent and stays.
        let target = resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "click", "target": "@obs-4:e1"}
            ]
        }))
        .unwrap();
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));

        // An application-wide observation names no window.
        let target = resolve(json!({
            "actions": [{"kind": "click", "target": "@obs-6:e1"}]
        }))
        .unwrap();
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title, None);

        // A batch that spans two applications names none of them.
        assert!(
            resolve(json!({
                "actions": [
                    {"kind": "click", "target": "@obs-1:e1"},
                    {"kind": "click", "target": "@obs-3:e1"}
                ]
            }))
            .is_none()
        );
        assert!(
            resolve(json!({
                "app": "app-1",
                "actions": [{"kind": "click", "target": "@obs-3:e1"}]
            }))
            .is_none()
        );
        // A window from another application conflicts with the app argument.
        assert!(resolve(json!({"app": "app-1", "window": "w3"})).is_none());

        // Any unresolved reference makes the whole call unresolved.
        assert!(
            resolve(json!({
                "actions": [
                    {"kind": "click", "target": "@obs-1:e1"},
                    {"kind": "click", "target": "@obs-9:e1"}
                ]
            }))
            .is_none()
        );
        assert!(resolve(json!({"app": "app-1", "window": "w9"})).is_none());
        assert!(
            resolve(json!({
                "app": "app-1",
                "actions": [
                    {"kind": "click", "target": "@obs-1:e1"},
                    {"kind": "click", "target": "@snap-1:e1"}
                ]
            }))
            .is_none()
        );

        // `has_activate` is kept when the resolved batch also activates.
        let target = resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "activate"}
            ]
        }))
        .unwrap();
        assert!(target.has_activate);
        assert_eq!(target.app_name, "Notes");
        assert_eq!(target.window_title.as_deref(), Some("Inbox"));
    }

    #[test]
    fn app_handle_cache_is_bounded_and_clears_with_the_link() {
        use serde_json::json;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

        let windows: Vec<serde_json::Value> = (0..130)
            .map(|index| {
                json!({
                    "app": format!("app-{index}"),
                    "window_id": format!("w{index}"),
                    "title": format!("Window {index}"),
                    "app_name": format!("App {index}")
                })
            })
            .collect();
        links.record_app_windows(
            computer,
            bot,
            &serde_json::Value::Array(windows).to_string(),
        );
        // The newest 128 applications and windows stay; the oldest two fall off.
        for app in ["app-0", "app-1"] {
            assert!(
                links
                    .resolve_app_target(computer, bot, &json!({"app": app}))
                    .is_none(),
                "{app} should be evicted"
            );
        }
        for window in ["w0", "w1"] {
            assert!(
                links
                    .resolve_app_target(computer, bot, &json!({"window": window}))
                    .is_none(),
                "{window} should be evicted"
            );
        }
        let newest = links
            .resolve_app_target(computer, bot, &json!({"app": "app-129"}))
            .unwrap();
        assert_eq!(newest.app_name, "App 129");
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"window": "w2"}))
                .is_some()
        );

        // Observations keep only the newest 32.
        for index in 0..33 {
            links.record_app_observe(
                computer,
                bot,
                &format!("app: app-2 (App 2)  window: w2  snapshot: obs-{index}\n"),
            );
        }
        assert!(
            links
                .resolve_app_target(
                    computer,
                    bot,
                    &json!({"actions": [{"target": "@obs-0:e1"}]})
                )
                .is_none(),
            "the oldest observation is evicted"
        );
        let newest = links
            .resolve_app_target(
                computer,
                bot,
                &json!({"actions": [{"target": "@obs-32:e1"}]}),
            )
            .unwrap();
        assert_eq!(newest.app_name, "App 2");

        // A closed connection's handles never resolve again.
        link.close();
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"app": "app-129"}))
                .is_none()
        );
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"window": "w2"}))
                .is_none()
        );
    }

    #[test]
    fn app_control_reason_order_is_offline_unsupported_permission_then_ready() {
        use neha_computer::channel::PlatformPermission;

        let links = ComputerLinks::new();
        let computer = Id::new();
        assert_eq!(links.app_control_unavailable_reason(computer), "offline");
        assert!(!links.app_control(computer, "local"));
        assert!(!links.has_app_driver(computer, "local"));
        assert_eq!(links.permission_granted(computer, "accessibility"), None);

        // A driver is required before permission can be the blocker.
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                apps: false,
                has_app_driver: false,
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "granted".to_owned(),
                }],
                ..ScreenDeclaration::default()
            },
            24,
            None,
        );
        assert!(!links.has_app_driver(computer, "local"));
        assert!(!links.has_app_driver(computer, "hosted"));
        assert_eq!(
            links.permission_granted(computer, "accessibility"),
            Some(true)
        );
        assert_eq!(
            links.app_control_unavailable_reason(computer),
            "unsupported"
        );
        assert!(!links.app_control(computer, "local"));

        // A driver without the operating-system grant asks for permission.
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                apps: false,
                has_app_driver: true,
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..ScreenDeclaration::default()
            },
            24,
            None,
        );
        assert!(links.has_app_driver(computer, "local"));
        assert_eq!(
            links.app_control_unavailable_reason(computer),
            "permission_required"
        );
        assert!(!links.app_control(computer, "local"));

        // The Linux `atspi` spelling is the same grant, applied without a
        // reconnect.
        assert!(link.update_permissions(vec![PlatformPermission {
            kind: "atspi".to_owned(),
            state: "granted".to_owned(),
        }]));
        assert_eq!(
            links.permission_granted(computer, "accessibility"),
            Some(true)
        );
        assert_eq!(links.app_control_unavailable_reason(computer), "disabled");
        assert!(links.app_control(computer, "local"));
    }

    #[test]
    fn offers_apps_follows_owner_local_and_driver_not_permission() {
        use neha_computer::channel::PlatformPermission;

        let links = ComputerLinks::new();
        let owner = Id::new();
        let computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                has_app_driver: true,
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..ScreenDeclaration::default()
            },
            24,
            None,
        );
        let local = computer_view(computer, owner, "local");
        assert!(
            links.offers_apps(&local, owner),
            "a driven Local Computer offers the tools before permission lands"
        );
        assert!(!links.offers_apps(&local, Id::new()));
        assert!(!links.offers_apps(&computer_view(computer, owner, "hosted"), owner));
        assert!(!links.offers_apps(&computer_view(Id::new(), owner, "local"), owner));

        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let _link = links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                has_app_driver: false,
                ..ScreenDeclaration::default()
            },
            24,
            None,
        );
        assert!(
            !links.offers_apps(&local, owner),
            "a machine with no driver never offers app tools"
        );
    }

    fn computer_view(id: Id, owner: Id, kind: &str) -> neha_record::state::ComputerView {
        neha_record::state::ComputerView {
            id,
            owner,
            kind: kind.to_owned(),
            online: true,
            working_dir: "/tmp/workspace".to_owned(),
            name: "Computer".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
            screen_geometry: None,
            space: true,
            paired: None,
            screen: false,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: None,
            app_control: false,
            permissions: Vec::new(),
            mcp_servers: None,
            mcp_error: None,
            asleep: false,
            starting: false,
            queued: None,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: false,
            supports_full_access: false,
            supports_cwd: false,
            execution_policy: None,
            app_grants: Vec::new(),
            require_foreground_consent: None,
            update_policy: None,
            path_style: Default::default(),
            sandboxed: None,
            home_bots: Vec::new(),
            granted_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
            update_status: None,
            update_target_version: None,
            update_target_build_id: None,
            update_capability: None,
            missing_capabilities: None,
            update_progress: None,
        }
    }

    #[test]
    fn a_granted_accessibility_permission_opens_app_control_without_reconnect() {
        use neha_computer::channel::PlatformPermission;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                apps: false,
                has_app_driver: true,
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..ScreenDeclaration::default()
            },
            24,
            None,
        );
        assert!(!links.app_control(computer, "local"));
        assert!(link.update_permissions(vec![PlatformPermission {
            kind: "accessibility".to_owned(),
            state: "granted".to_owned(),
        }]));
        assert!(
            links.app_control(computer, "local"),
            "a later permission observation opens the declared app surface"
        );
        // Repeating the same granted observation is not a change.
        assert!(!link.update_permissions(vec![PlatformPermission {
            kind: "accessibility".to_owned(),
            state: "granted".to_owned(),
        }]));
    }

    #[test]
    fn a_granted_accessibility_permission_does_not_open_app_control_without_a_driver() {
        use neha_computer::channel::PlatformPermission;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                apps: false,
                has_app_driver: false,
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..ScreenDeclaration::default()
            },
            24,
            None,
        );
        assert!(link.update_permissions(vec![PlatformPermission {
            kind: "accessibility".to_owned(),
            state: "granted".to_owned(),
        }]));
        assert!(
            !links.app_control(computer, "local"),
            "a machine with neither dsh-cua nor agent-desktop keeps app control off"
        );
    }

    #[test]
    fn a_greeting_mcp_error_is_recorded_and_cleared_by_the_next_greeting() {
        let (links, computer, link, _outgoing) = connected();
        assert_eq!(links.mcp_error(computer), None);
        link.set_mcp_error(Some("mcp.json must be private to its owner".to_owned()));
        assert_eq!(
            links.mcp_error(computer).as_deref(),
            Some("mcp.json must be private to its owner")
        );
        link.set_mcp_error(None);
        assert_eq!(links.mcp_error(computer), None);
    }

    #[test]
    fn a_new_mcp_greeting_epoch_isolates_stale_list_answers_and_flight_guard() {
        use neha_computer::channel::{McpServerInfo, McpServerState, McpToolInfo};
        use serde_json::json;

        let (links, computer, link, _outgoing) = connected();
        let server = |name: &str| McpServerInfo {
            name: name.to_owned(),
            state: McpServerState::Idle,
            tool_count: None,
        };
        let tools = vec![McpToolInfo {
            name: "echo".to_owned(),
            description: "Echo.".to_owned(),
            input_schema: json!({"type": "object"}),
            read_only_hint: None,
            destructive_hint: false,
        }];
        link.set_mcp_servers(vec![server("s")]);
        let old_epoch = link.mcp_epoch.load(Ordering::SeqCst);
        link.set_mcp_servers(vec![server("s")]);
        let new_epoch = link.mcp_epoch.load(Ordering::SeqCst);
        assert!(new_epoch > old_epoch, "a greeting advances the MCP epoch");
        let stale_answer = Answer::McpTools {
            tools: tools.clone(),
            error: None,
        };
        link.note_mcp_tools("s", &stale_answer, old_epoch, None);
        assert!(
            link.mcp_cached_tools("s").is_none(),
            "a late answer from an older greeting cannot populate the cache"
        );
        link.mcp_note_tools("s", &tools);
        assert!(link.mcp_cached_tools("s").is_some());
        link.set_mcp_error(Some("bad mcp.json".to_owned()));
        assert!(link.mcp_lists.lock().unwrap().active.is_empty());
        assert!(link.mcp_cached_tools("s").is_none());
        link.note_mcp_tools("s", &stale_answer, new_epoch, None);
        assert!(
            link.mcp_cached_tools("s").is_none(),
            "an error greeting's epoch invalidates an older answer"
        );

        // A stale guard must not remove a newer epoch's flight.
        link.set_mcp_error(None);
        link.set_mcp_servers(vec![server("s")]);
        let (sender_old, receiver_old) = tokio::sync::watch::channel(None);
        link.mcp_lists.lock().unwrap().active.insert(
            "s".to_owned(),
            super::McpListFlightEntry {
                receiver: receiver_old,
                live: false,
                flight_id: 1,
            },
        );
        let before_greeting = link.mcp_epoch.load(Ordering::SeqCst);
        link.set_mcp_servers(vec![server("s")]);
        let (_sender_new, receiver_new) = tokio::sync::watch::channel(None);
        {
            let mut flights = link.mcp_lists.lock().unwrap();
            flights.latest_id.insert("s".to_owned(), 2);
            flights.active.insert(
                "s".to_owned(),
                super::McpListFlightEntry {
                    receiver: receiver_new,
                    live: true,
                    flight_id: 2,
                },
            );
        }
        drop(super::McpListFlightGuard {
            link: Arc::clone(&link),
            server: "s".to_owned(),
            epoch: before_greeting,
            flight_id: 1,
        });
        assert!(
            link.mcp_lists.lock().unwrap().active.contains_key("s"),
            "a stale flight guard cannot remove a newer greeting's flight"
        );
        drop(sender_old);
        // A superseded flight cannot overwrite a newer live flight's tools or state.
        let active_epoch = link.mcp_epoch.load(Ordering::SeqCst);
        link.note_mcp_tools("s", &stale_answer, active_epoch, Some(1));
        assert!(
            link.mcp_cached_tools("s").is_none(),
            "a superseded flight cannot write cached tools"
        );
        // A timeout/failure on the active flight must clear cached tools and tool_count.
        link.mcp_note_tools("s", &tools);
        assert!(link.mcp_cached_tools("s").is_some());
        link.note_mcp_failed("s", active_epoch, Some(1));
        assert!(
            link.mcp_cached_tools("s").is_some(),
            "a superseded flight timeout cannot wipe a newer live flight's cache"
        );
        link.note_mcp_failed("s", active_epoch, Some(2));
        assert!(
            link.mcp_cached_tools("s").is_none(),
            "a failed/timed-out active probe clears cached tools"
        );
        assert_eq!(link.mcp_servers()[0].tool_count, None);
        assert_eq!(link.mcp_servers()[0].state, McpServerState::Failed);
        assert_eq!(computer, link.computer);
        assert_eq!(links.connected(), 1);
    }

    #[tokio::test]
    async fn a_panicking_mcp_list_flight_removes_its_receiver() {
        use neha_computer::channel::{McpServerInfo, McpServerState};

        let (_links, _computer, link, _outgoing) = connected();
        link.set_mcp_servers(vec![McpServerInfo {
            name: "s".to_owned(),
            state: McpServerState::Idle,
            tool_count: None,
        }]);
        let (_sender, receiver) = tokio::sync::watch::channel(None);
        link.mcp_lists.lock().unwrap().active.insert(
            "s".to_owned(),
            super::McpListFlightEntry {
                receiver,
                live: false,
                flight_id: 7,
            },
        );
        let epoch = link.mcp_epoch.load(Ordering::SeqCst);
        let task_link = Arc::clone(&link);
        let handle = tokio::spawn(async move {
            let _guard = super::McpListFlightGuard {
                link: Arc::clone(&task_link),
                server: "s".to_owned(),
                epoch,
                flight_id: 7,
            };
            panic!("simulated MCP list task panic");
        });
        assert!(
            handle
                .await
                .expect_err("the simulated task panics")
                .is_panic()
        );
        assert!(
            !link.mcp_lists.lock().unwrap().active.contains_key("s"),
            "the Drop guard removes a flight left by a panicking task"
        );
    }

    #[test]
    fn a_greeting_mcp_error_is_bounded_to_one_kib_of_utf8() {
        let long = "é".repeat(700);
        let bounded = bounded_mcp_error(Some(long.clone())).expect("the error is kept");
        assert!(bounded.len() <= MAX_MCP_ERROR_BYTES);
        assert!(bounded.len() >= MAX_MCP_ERROR_BYTES - 1);
        assert!(long.starts_with(&bounded));
        assert_eq!(bounded_mcp_error(None), None);
    }

    #[test]
    fn a_local_computers_managed_office_python_is_kept_until_cleared_disconnected_or_removed() {
        let (links, computer, link, _outgoing) = connected();
        assert_eq!(
            links.local_office_python(computer),
            None,
            "a channel that never reported a path has none"
        );

        let path = "/home/ada/.neha/runtime/office/bin/python";
        link.set_office_python(Some(path.to_owned()));
        assert_eq!(
            links.local_office_python(computer),
            Some(path.to_owned()),
            "a live channel reports the verified managed Python"
        );

        // A later greeting without the field clears the old value.
        link.set_office_python(None);
        assert_eq!(links.local_office_python(computer), None);

        // Reconnecting with an old greeting replaces the link and clears it.
        link.set_office_python(Some(path.to_owned()));
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let replacement = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
        assert_eq!(
            links.local_office_python(computer),
            None,
            "a replacement greeting without the field clears the old path"
        );

        replacement.set_office_python(Some(path.to_owned()));
        assert!(links.disconnect(&replacement));
        assert_eq!(
            links.local_office_python(computer),
            None,
            "disconnecting clears the managed Python"
        );

        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let removed = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
        removed.set_office_python(Some(path.to_owned()));
        links.clear_metadata(computer);
        assert_eq!(
            links.local_office_python(computer),
            None,
            "removing a Computer clears its managed Python"
        );
    }

    #[test]
    fn a_reported_managed_office_python_must_be_bounded_and_free_of_control_characters() {
        let (links, computer, link, _outgoing) = connected();
        let overlong = format!("/{}", "a".repeat(MAX_OFFICE_PYTHON_BYTES));
        for rejected in [
            String::new(),
            "   ".to_owned(),
            "/home/ada/.neha/runtime/office/bin/python\ninjected".to_owned(),
            "/home/ada/.neha/runtime/office/bin/python\0".to_owned(),
            "/home/ada/.neha/runtime/office/bin/python\t".to_owned(),
            "/home/ada/office/\u{7}/python".to_owned(),
            overlong,
        ] {
            link.set_office_python(Some(rejected.clone()));
            assert_eq!(
                links.local_office_python(computer),
                None,
                "a path outside the Host bounds is dropped: {rejected:?}"
            );
        }

        let max = format!("/{}", "a".repeat(MAX_OFFICE_PYTHON_BYTES - 1));
        assert_eq!(max.len(), MAX_OFFICE_PYTHON_BYTES);
        link.set_office_python(Some(max.clone()));
        assert_eq!(links.local_office_python(computer), Some(max));
    }

    fn wire_server(name: &str) -> ComputerMcpServerConfig {
        ComputerMcpServerConfig {
            name: name.to_owned(),
            command: "npx".to_owned(),
            args: vec!["-y".to_owned(), "server".to_owned()],
            env: std::collections::BTreeMap::from([(
                "API_TOKEN".to_owned(),
                "owner-value".to_owned(),
            )]),
            cwd: Some("/home/ada/work".to_owned()),
            idle_timeout_secs: Some(600),
            startup_timeout_secs: Some(30),
            call_timeout_secs: Some(120),
        }
    }

    #[tokio::test]
    async fn computer_mcp_config_requests_send_the_complete_table_and_resolve_answers() {
        let (_links, _computer, link, mut outgoing) = connected();
        let servers = vec![wire_server("local")];
        let mut get = Box::pin(link.mcp_config_get(21));
        let frame = tokio::select! {
            frame = outgoing.recv() => frame.expect("the get request is queued"),
            result = &mut get => panic!("the get ended before its request: {result:?}"),
        };
        assert_eq!(frame, HostFrame::McpConfigGet { id: 21 });
        link.deliver(
            21,
            Answer::McpConfig {
                servers: servers.clone(),
                error: None,
            },
        );
        match get.await {
            Answer::McpConfig {
                servers: got,
                error,
            } => {
                assert_eq!(got, servers);
                assert!(error.is_none());
            }
            other => panic!("expected the MCP configuration answer, got {other:?}"),
        }

        let mut set = Box::pin(link.mcp_config_set(22, servers.clone()));
        let frame = tokio::select! {
            frame = outgoing.recv() => frame.expect("the set request is queued"),
            result = &mut set => panic!("the set ended before its request: {result:?}"),
        };
        assert_eq!(
            frame,
            HostFrame::McpConfigSet {
                id: 22,
                servers: servers.clone(),
            }
        );
        link.deliver(
            22,
            Answer::McpConfig {
                servers: Vec::new(),
                error: Some("the Computer MCP server \"local\" needs a command".to_owned()),
            },
        );
        match set.await {
            Answer::McpConfig { servers, error } => {
                assert!(servers.is_empty());
                assert_eq!(
                    error.as_deref(),
                    Some("the Computer MCP server \"local\" needs a command")
                );
            }
            other => panic!("expected the MCP configuration answer, got {other:?}"),
        }
    }

    #[test]
    fn computer_mcp_config_answers_and_inventory_pushes_map_as_expected() {
        let servers = vec![wire_server("local")];
        let (id, resolved) = answer(DeviceFrame::McpConfig {
            id: 31,
            servers: servers.clone(),
            error: None,
        })
        .expect("the configuration answer names its request");
        assert_eq!(id, 31);
        assert!(matches!(
            resolved,
            Answer::McpConfig { servers: got, error: None } if got == servers
        ));
        let (id, resolved) = answer(DeviceFrame::McpConfig {
            id: 32,
            servers: Vec::new(),
            error: Some("bad configuration".to_owned()),
        })
        .expect("the refusal names its request");
        assert_eq!(id, 32);
        assert!(matches!(
            resolved,
            Answer::McpConfig { servers, error: Some(reason) }
                if servers.is_empty() && reason == "bad configuration"
        ));
        assert!(
            answer(DeviceFrame::McpInventoryUpdated {
                servers: vec![neha_computer::channel::McpServerInfo {
                    name: "local".to_owned(),
                    state: neha_computer::channel::McpServerState::Running,
                    tool_count: Some(2),
                }],
                error: None,
            })
            .is_none(),
            "the inventory push answers no pending request"
        );
    }

    #[tokio::test]
    async fn a_remove_empty_bot_dir_notice_reaches_a_live_link_only() {
        let (links, computer, _link, mut outgoing) = connected();
        assert!(links.remove_empty_bot_dir(computer, "bot-1"));
        assert_eq!(
            outgoing.recv().await,
            Some(HostFrame::RemoveEmptyBotDir {
                workspace_dir: "bot-1".to_owned(),
            })
        );

        let offline = ComputerLinks::new();
        assert!(
            !offline.remove_empty_bot_dir(computer, "bot-1"),
            "an offline Computer has no channel to receive the frame"
        );
    }

    fn capability(reason: UpdateUnavailableReason) -> ComputerUpdateCapability {
        ComputerUpdateCapability::ManualOnly { reason }
    }

    fn legacy_manual() -> ComputerUpdateCapability {
        capability(UpdateUnavailableReason::LegacyDaemon)
    }

    fn metadata(
        app_version: Option<&str>,
        build_id: Option<&str>,
        update_capability: Option<ComputerUpdateCapability>,
    ) -> HelloMetadata {
        let capabilities = if app_version == Some(neha::build_info::APP_VERSION) {
            neha::computer::ChannelCapabilities::advertised()
        } else {
            Vec::new()
        };
        HelloMetadata {
            app_version: app_version.map(str::to_owned),
            build_id: build_id.map(str::to_owned),
            target_triple: None,
            update_capability,
            reported_channel_version: None,
            capabilities,
        }
    }

    fn connect_full(
        links: &ComputerLinks,
        computer: Id,
        version: u32,
        metadata: HelloMetadata,
    ) -> (Arc<ComputerLink>, mpsc::Receiver<HostFrame>) {
        let (frames, outgoing) = mpsc::channel(FRAME_QUEUE);
        let link = links.connect_with_hello(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            version,
            None,
            metadata,
        );
        (link, outgoing)
    }

    #[test]
    fn an_old_working_link_reports_an_available_update_and_missing_capabilities() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, _outgoing) = connect_full(&links, computer, 27, HelloMetadata::default());
        let info = links
            .update_info(computer)
            .expect("an online link reports its update state");
        assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
        assert_eq!(
            info.target_version.as_deref(),
            Some(neha::build_info::APP_VERSION)
        );
        assert_eq!(
            info.target_build_id,
            neha::build_info::build_id().map(str::to_owned)
        );
        assert_eq!(info.capability, Some(legacy_manual()));
        assert_eq!(
            info.missing_capabilities,
            vec![
                ComputerFeature::RemoteUpdate,
                ComputerFeature::DocumentEngine,
            ]
        );
    }

    #[test]
    fn a_current_link_is_up_to_date_and_a_different_app_version_is_available() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (link, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some(neha::build_info::APP_VERSION),
                neha::build_info::build_id(),
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        assert_eq!(link.channel_version(), CHANNEL_VERSION);
        let info = links.update_info(computer).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
        assert_eq!(info.target_version, None);
        assert_eq!(info.target_build_id, None);
        assert_eq!(info.capability, Some(ComputerUpdateCapability::OneClick));
        assert!(info.missing_capabilities.is_empty());

        let previous = format!("{}-previous", neha::build_info::APP_VERSION);
        let other = Id::new();
        let (_link, _outgoing) = connect_full(
            &links,
            other,
            CHANNEL_VERSION,
            metadata(Some(&previous), None, None),
        );
        let info = links.update_info(other).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
        assert_eq!(
            info.target_version.as_deref(),
            Some(neha::build_info::APP_VERSION)
        );
        assert_eq!(info.capability, Some(legacy_manual()));

        // A newer Computer that negotiated into the Space's window reports
        // `UpToDate` rather than prompting a downgrade.
        let newer = Id::new();
        let (newer_link, _outgoing) = connect_full(
            &links,
            newer,
            CHANNEL_VERSION,
            HelloMetadata {
                app_version: Some("2099.1.1".to_owned()),
                build_id: Some("newer-build".to_owned()),
                target_triple: None,
                update_capability: Some(ComputerUpdateCapability::OneClick),
                reported_channel_version: Some(CHANNEL_VERSION + 1),
                capabilities: vec![
                    neha::computer::CODING_CONVERSATION_CAPABILITY.to_owned(),
                    "future_capability".to_owned(),
                ],
            },
        );
        assert!(newer_link.has_capability(neha::computer::CODING_CONVERSATION_CAPABILITY));
        assert!(!newer_link.has_capability("future_capability"));
        let info = links.update_info(newer).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
        assert_eq!(info.target_version, None);
        assert_eq!(info.target_build_id, None);
        assert!(info.missing_capabilities.is_empty());
    }

    #[test]
    fn a_maintenance_connection_never_evicts_a_working_link() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (full, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some(neha::build_info::APP_VERSION),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let refused = links.register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        );
        assert!(refused.is_none(), "a live working link is never evicted");
        assert!(!full.is_closed());
        assert!(links.online(computer));
        assert!(links.maintenance_link(computer).is_none());
        assert_eq!(
            links.update_info(computer).expect("online").status,
            ComputerUpdateStatus::UpToDate
        );
    }

    #[test]
    fn maintenance_registration_replaces_old_maintenance_and_full_clears_it() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let first = links
            .register_maintenance(
                computer,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .expect("a maintenance channel registers without a working link");
        let info = links.update_info(computer).expect("maintenance state");
        assert_eq!(info.status, ComputerUpdateStatus::UpdateRequired);
        assert!(
            !links.online(computer) && links.link(computer).is_none(),
            "a maintenance channel is never a working link"
        );
        assert_eq!(
            info.target_version.as_deref(),
            Some(neha::build_info::APP_VERSION)
        );
        assert_eq!(
            info.target_build_id,
            neha::build_info::build_id().map(str::to_owned)
        );
        assert_eq!(info.capability, Some(ComputerUpdateCapability::OneClick));

        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let second = links
            .register_maintenance(
                computer,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::DesktopApp)),
                frames,
            )
            .expect("a replacement maintenance channel registers");
        assert!(first.is_closed(), "the replaced maintenance channel closes");
        assert!(Arc::ptr_eq(
            &links
                .maintenance_link(computer)
                .expect("current maintenance"),
            &second
        ));
        assert_eq!(
            links
                .update_info(computer)
                .expect("maintenance state")
                .capability,
            Some(ComputerUpdateCapability::DesktopApp)
        );

        assert!(links.remove_maintenance(&second));
        assert!(second.is_closed());
        links.record_rejection(
            computer,
            ComputerRejection {
                status: ComputerUpdateStatus::SpaceOutdated,
                channel_version: CHANNEL_VERSION + 1,
                app_version: None,
                build_id: None,
                update_capability: None,
            },
        );
        assert_eq!(
            links
                .update_info(computer)
                .expect("recorded refusal")
                .status,
            ComputerUpdateStatus::SpaceOutdated
        );

        let (full, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some(neha::build_info::APP_VERSION),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        assert!(!full.is_closed());
        assert!(links.maintenance_link(computer).is_none());
        let info = links.update_info(computer).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
        assert_eq!(info.capability, Some(ComputerUpdateCapability::OneClick));
    }

    #[test]
    fn recorded_rejections_report_update_required_or_space_outdated() {
        let links = ComputerLinks::new();
        let required = Id::new();
        links.record_rejection(
            required,
            ComputerRejection {
                status: ComputerUpdateStatus::UpdateRequired,
                channel_version: 26,
                app_version: Some("old".to_owned()),
                build_id: None,
                update_capability: None,
            },
        );
        let info = links.update_info(required).expect("recorded refusal");
        assert_eq!(info.status, ComputerUpdateStatus::UpdateRequired);
        assert_eq!(
            info.target_version.as_deref(),
            Some(neha::build_info::APP_VERSION)
        );
        assert_eq!(
            info.target_build_id,
            neha::build_info::build_id().map(str::to_owned)
        );
        assert_eq!(info.capability, Some(legacy_manual()));
        assert_eq!(
            info.missing_capabilities,
            vec![
                ComputerFeature::RemoteUpdate,
                ComputerFeature::DocumentEngine,
            ]
        );

        let outdated = Id::new();
        links.record_rejection(
            outdated,
            ComputerRejection {
                status: ComputerUpdateStatus::SpaceOutdated,
                channel_version: CHANNEL_VERSION + 1,
                app_version: None,
                build_id: None,
                update_capability: Some(ComputerUpdateCapability::OneClick),
            },
        );
        let info = links.update_info(outdated).expect("recorded refusal");
        assert_eq!(info.status, ComputerUpdateStatus::SpaceOutdated);
        assert_eq!(info.target_version, None);
        assert_eq!(info.target_build_id, None);
        assert_eq!(info.capability, None);
        assert!(info.missing_capabilities.is_empty());
    }

    #[tokio::test]
    async fn forget_and_clear_metadata_remove_maintenance_rejection_and_notice_dedup() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let maintenance = links
            .register_maintenance(
                computer,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .expect("registers");
        let target = links
            .claim_update_notice(computer)
            .expect("first blocked target earns a push");
        assert_eq!(target.0, neha::build_info::APP_VERSION);
        assert_eq!(target.1, neha::build_info::build_id().map(str::to_owned));
        assert_eq!(
            links.claim_update_notice(computer),
            None,
            "the same target is notified once"
        );
        assert!(links.remove_maintenance(&maintenance));
        assert!(maintenance.is_closed());
        assert_eq!(links.update_info(computer), None);

        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let maintenance = links
            .register_maintenance(
                computer,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .expect("registers again");
        assert_eq!(
            links.claim_update_notice(computer),
            None,
            "reconnecting to the same blocked target does not re-notify"
        );
        links.record_rejection(
            computer,
            ComputerRejection {
                status: ComputerUpdateStatus::UpdateRequired,
                channel_version: 26,
                app_version: None,
                build_id: None,
                update_capability: None,
            },
        );
        assert!(links.forget(computer).await);
        assert!(maintenance.is_closed());
        assert!(links.maintenance_link(computer).is_none());
        assert_eq!(
            links.update_info(computer),
            None,
            "forget clears the recorded refusal"
        );

        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let maintenance = links
            .register_maintenance(
                computer,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .expect("registers after forget");
        assert!(
            links.claim_update_notice(computer).is_some(),
            "forget clears the dedup key"
        );
        links.record_rejection(
            computer,
            ComputerRejection {
                status: ComputerUpdateStatus::SpaceOutdated,
                channel_version: CHANNEL_VERSION + 1,
                app_version: None,
                build_id: None,
                update_capability: None,
            },
        );
        links.clear_metadata(computer);
        assert!(maintenance.is_closed());
        assert!(links.maintenance_link(computer).is_none());
        assert_eq!(links.update_info(computer), None);
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        links
            .register_maintenance(
                computer,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .expect("registers after clear_metadata");
        assert!(
            links.claim_update_notice(computer).is_some(),
            "clear_metadata clears the dedup key"
        );
    }

    #[test]
    fn update_notice_dedup_is_bounded_and_forgets_a_removed_computer() {
        let mut notices = UpdateNotices::default();
        let computer = Id::new();
        let key = |index: usize| UpdateNoticeKey {
            computer,
            target_version: format!("v{index}"),
            target_build_id: None,
        };
        for index in 0..MAX_UPDATE_NOTICES {
            assert!(notices.claim(key(index)), "new key {index}");
        }
        assert!(!notices.claim(key(0)), "a seen key is not claimed again");
        assert!(
            notices.claim(key(MAX_UPDATE_NOTICES)),
            "one past the cap is claimed and evicts the oldest"
        );
        assert!(
            notices.claim(key(0)),
            "the evicted key can be claimed again"
        );
        notices.remove_computer(computer);
        assert!(
            notices.claim(key(MAX_UPDATE_NOTICES)),
            "removal forgets every key for the Computer"
        );
    }

    fn apply_update_frame(request_id: &str) -> HostFrame {
        HostFrame::ApplyUpdate {
            request_id: request_id.to_owned(),
            target_version: neha::build_info::APP_VERSION.to_owned(),
            target_build_id: Some("build-a".to_owned()),
            manifest_path: "/api/computer/update/manifest".to_owned(),
            expected_sha256: Some("abc".to_owned()),
            desktop_feed_ticket: None,
        }
    }

    fn progress(stage: UpdateStage, message: Option<&str>) -> ComputerUpdateProgress {
        ComputerUpdateProgress {
            stage,
            progress_pct: None,
            message: message.map(str::to_owned),
        }
    }

    #[test]
    fn a_second_dispatch_is_refused_until_the_first_update_settles() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, mut outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );

        links
            .dispatch_update(computer, apply_update_frame("update-1"))
            .expect("the first dispatch is admitted");
        assert_eq!(
            links.dispatch_update(computer, apply_update_frame("update-2")),
            Err(UpdateDispatchRefusal::InFlight)
        );
        assert!(matches!(
            outgoing.try_recv(),
            Ok(HostFrame::ApplyUpdate { request_id, .. }) if request_id == "update-1"
        ));
        assert!(outgoing.try_recv().is_err(), "only one frame was sent");

        links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::Failed, Some("digest mismatch")),
        );
        links
            .dispatch_update(computer, apply_update_frame("update-3"))
            .expect("a settled failure admits a fresh request");
        assert!(matches!(
            outgoing.try_recv(),
            Ok(HostFrame::ApplyUpdate { request_id, .. }) if request_id == "update-3"
        ));
    }

    #[test]
    fn a_failed_send_rolls_back_the_tracked_reservation() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        drop(outgoing);

        assert_eq!(
            links.dispatch_update(computer, apply_update_frame("update-1")),
            Err(UpdateDispatchRefusal::Offline)
        );
        assert!(
            links.tracked_update(computer).is_none(),
            "a frame that never left the Space reserves no in-flight update"
        );
    }

    #[test]
    fn report_deadline_outlives_the_engine_and_uses_the_last_progress() {
        assert!(
            UPDATE_REPORT_TIMEOUT >= std::time::Duration::from_secs(60 * 60),
            "the engine may legally spend about 45 minutes before restarting"
        );
        let links = ComputerLinks::new();
        let computer = Id::new();
        let now = std::time::Instant::now();
        links.updates.lock().unwrap().insert(
            computer,
            TrackedUpdate {
                request_id: "update-1".to_owned(),
                target_version: neha::build_info::APP_VERSION.to_owned(),
                target_build_id: Some("build-a".to_owned()),
                started_at: now - std::time::Duration::from_secs(55 * 60),
                last_progress_at: now - std::time::Duration::from_secs(50 * 60),
                progress: progress(UpdateStage::Downloading, None),
                desktop_app: false,
                handed_off: false,
            },
        );

        assert!(
            !links.tracked_update(computer).unwrap().is_settled(),
            "a temporary disconnect and a 50-minute-old report are not failure"
        );
        links
            .updates
            .lock()
            .unwrap()
            .get_mut(&computer)
            .unwrap()
            .last_progress_at = now - UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1);
        let tracked = links.tracked_update(computer).unwrap();
        assert!(tracked.is_settled());
        assert_eq!(tracked.progress.stage, UpdateStage::Failed);
        assert!(
            tracked
                .progress
                .message
                .as_deref()
                .is_some_and(|message| { message.contains("reporting deadline") }),
            "the refusal names the reporting deadline, not a guessed disconnect"
        );
    }

    #[test]
    fn a_desktop_handoff_timeout_is_not_a_failed_update() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::DesktopApp)),
        );
        links
            .dispatch_update(computer, apply_update_frame("desktop-1"))
            .unwrap();
        links.report_update_progress(
            computer,
            "desktop-1",
            progress(UpdateStage::Installing, None),
        );
        links
            .updates
            .lock()
            .unwrap()
            .get_mut(&computer)
            .unwrap()
            .last_progress_at =
            std::time::Instant::now() - UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1);

        let tracked = links.tracked_update(computer).unwrap();
        assert!(tracked.handed_off, "the Desktop shell owns the outcome");
        assert_eq!(tracked.progress.stage, UpdateStage::Installing);
        assert!(
            tracked
                .progress
                .message
                .as_deref()
                .is_some_and(|message| { message.contains("Desktop shell") }),
            "the owner is told where to check the outcome"
        );
        let info = links.update_info(computer).unwrap();
        assert_ne!(info.status, ComputerUpdateStatus::Updating);
        assert!(info.progress.is_some(), "the handoff notice stays visible");

        assert!(links.report_update_progress(
            computer,
            "desktop-1",
            progress(UpdateStage::Succeeded, None),
        ));
        assert!(
            !links.tracked_update(computer).unwrap().handed_off,
            "a late Desktop report resumes ordinary terminal handling"
        );
    }

    #[test]
    fn a_dispatched_update_follows_its_progress_on_a_working_link() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, mut outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        assert_eq!(
            links.update_info(computer).expect("online").status,
            ComputerUpdateStatus::UpdateAvailable
        );

        links
            .dispatch_update(computer, apply_update_frame("update-1"))
            .expect("a v29 working link carries the update");
        assert!(matches!(
            outgoing.try_recv(),
            Ok(HostFrame::ApplyUpdate { .. })
        ));
        let info = links.update_info(computer).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::Updating);
        assert_eq!(
            info.target_version.as_deref(),
            Some(neha::build_info::APP_VERSION)
        );
        assert_eq!(info.progress, Some(progress(UpdateStage::Queued, None)));

        assert!(
            links.report_update_progress(
                computer,
                "update-1",
                progress(UpdateStage::Downloading, None)
            ),
            "a new stage changes the view"
        );
        assert!(
            !links.report_update_progress(
                computer,
                "update-1",
                progress(UpdateStage::Downloading, None)
            ),
            "a repeated stage changes nothing"
        );
        assert!(
            !links.report_update_progress(computer, "other", progress(UpdateStage::Failed, None)),
            "a report for another request is ignored"
        );
        assert_eq!(
            links.update_info(computer).expect("online").progress,
            Some(progress(UpdateStage::Downloading, None))
        );

        links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::Failed, Some("digest mismatch")),
        );
        let info = links.update_info(computer).expect("online");
        assert_eq!(
            info.status,
            ComputerUpdateStatus::UpdateAvailable,
            "a failed update leaves the Computer behind, not updating"
        );
        assert_eq!(
            info.progress,
            Some(progress(UpdateStage::Failed, Some("digest mismatch"))),
            "the owner sees why it failed"
        );
    }

    #[test]
    fn a_maintenance_link_carries_an_update_but_a_legacy_or_offline_daemon_is_refused() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (frames, mut outgoing) = mpsc::channel(FRAME_QUEUE);
        links
            .register_maintenance(computer, CHANNEL_VERSION, HelloMetadata::default(), frames)
            .expect("registers");
        links
            .dispatch_update(computer, apply_update_frame("update-1"))
            .expect("a maintenance link carries the update");
        assert!(matches!(
            outgoing.try_recv(),
            Ok(HostFrame::ApplyUpdate { .. })
        ));
        assert_eq!(
            links.update_info(computer).expect("maintenance").status,
            ComputerUpdateStatus::Updating
        );

        // A version 28 daemon cannot decode the frame: nothing is sent and
        // the Computer stays as it was.
        let legacy = Id::new();
        let (_link, mut legacy_outgoing) = connect_full(
            &links,
            legacy,
            28,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        assert_eq!(
            links.dispatch_update(legacy, apply_update_frame("update-2")),
            Err(UpdateDispatchRefusal::DaemonTooOld)
        );
        assert!(legacy_outgoing.try_recv().is_err(), "nothing was sent");
        assert_eq!(
            links.update_info(legacy).expect("online").status,
            ComputerUpdateStatus::UpdateAvailable
        );

        let offline = Id::new();
        assert_eq!(
            links.dispatch_update(offline, apply_update_frame("update-3")),
            Err(UpdateDispatchRefusal::Offline)
        );
    }

    #[test]
    fn an_update_leaves_a_restarting_computer_updating_until_it_reports() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (link, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        links
            .dispatch_update(computer, apply_update_frame("update-1"))
            .unwrap();
        links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::Restarting, None),
        );

        // The daemon replaces itself: the old channel goes, the new one
        // greets at the target version, and the trace clears.
        assert!(links.disconnect(&link));
        assert_eq!(
            links.update_info(computer).expect("still tracked").status,
            ComputerUpdateStatus::Updating,
            "a restarting update waits for the replacement channel"
        );
        let (_new, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some(neha::build_info::APP_VERSION),
                Some("build-a"),
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        let info = links.update_info(computer).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
        assert_eq!(info.progress, None, "a success leaves no trace");
        assert!(
            !links.report_update_progress(
                computer,
                "update-1",
                progress(UpdateStage::Succeeded, None)
            ),
            "the late success report for the cleared request changes nothing"
        );
    }

    #[test]
    fn a_rolled_back_update_stays_visible_on_the_old_version() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (link, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        links
            .dispatch_update(computer, apply_update_frame("update-1"))
            .unwrap();
        links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::Restarting, None),
        );
        assert!(links.disconnect(&link));

        // The new executable never came back; the old one reconnected.
        let (_old, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        let info = links.update_info(computer).expect("online");
        assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
        assert_eq!(
            info.progress.map(|progress| progress.stage),
            Some(UpdateStage::RolledBack),
            "the owner learns the machine came back on its old version"
        );
        // The daemon's own report lands afterwards and refines the trace.
        assert!(links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::RolledBack, Some("handshake timed out"))
        ));
        assert_eq!(
            links.update_info(computer).expect("online").progress,
            Some(progress(
                UpdateStage::RolledBack,
                Some("handshake timed out")
            ))
        );
    }

    #[test]
    fn reconnect_and_rejection_reconcile_tracked_updates_and_guard_live_links() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (link, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        links
            .dispatch_update(computer, apply_update_frame("update-pre-restart"))
            .unwrap();
        links.report_update_progress(
            computer,
            "update-pre-restart",
            progress(UpdateStage::Downloading, Some("40%")),
        );

        // A stale daemon's rejection must not overwrite a live working link.
        links.record_rejection(
            computer,
            ComputerRejection {
                status: ComputerUpdateStatus::SpaceOutdated,
                channel_version: CHANNEL_VERSION + 1,
                app_version: None,
                build_id: None,
                update_capability: None,
            },
        );
        assert_eq!(
            links.update_info(computer).unwrap().status,
            ComputerUpdateStatus::Updating,
            "a live working link ignores a stale rejection"
        );

        // Reconnecting before Restarting settles the aborted channel-bound
        // update task as Failed instead of leaving it Updating for 60 minutes.
        assert!(links.disconnect(&link));
        let (_reconnected, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
        );
        let info = links.update_info(computer).unwrap();
        assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
        assert_eq!(
            info.progress.as_ref().map(|p| p.stage),
            Some(UpdateStage::Failed)
        );

        // Maintenance registration clears stale rejections and reconciles a
        // restarting update back to RolledBack.
        let maint_computer = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let first = links
            .register_maintenance(
                maint_computer,
                CHANNEL_VERSION,
                metadata(
                    Some("2026.11.1"),
                    None,
                    Some(ComputerUpdateCapability::OneClick),
                ),
                frames,
            )
            .unwrap();
        links
            .dispatch_update(maint_computer, apply_update_frame("maint-1"))
            .unwrap();
        links.report_update_progress(
            maint_computer,
            "maint-1",
            progress(UpdateStage::Restarting, None),
        );
        assert!(links.remove_maintenance(&first));
        // A stale rejection while disconnected is cleared when the maintenance
        // channel registers again.
        links.record_rejection(
            maint_computer,
            ComputerRejection {
                status: ComputerUpdateStatus::SpaceOutdated,
                channel_version: CHANNEL_VERSION + 1,
                app_version: None,
                build_id: None,
                update_capability: None,
            },
        );
        // Re-set the restarting update to verify maintenance reconnect
        // reconciles Restarting -> RolledBack and clears last_rejection.
        {
            let mut updates = links.updates.lock().unwrap();
            updates.get_mut(&maint_computer).unwrap().progress =
                progress(UpdateStage::Restarting, None);
        }
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let second = links
            .register_maintenance(
                maint_computer,
                CHANNEL_VERSION,
                metadata(
                    Some("2026.11.1"),
                    None,
                    Some(ComputerUpdateCapability::OneClick),
                ),
                frames,
            )
            .unwrap();
        let info = links.update_info(maint_computer).unwrap();
        assert_eq!(info.status, ComputerUpdateStatus::UpdateRequired);
        assert_eq!(
            info.progress.as_ref().map(|p| p.stage),
            Some(UpdateStage::RolledBack)
        );
        assert!(links.remove_maintenance(&second));
        assert!(
            links
                .last_rejection
                .lock()
                .unwrap()
                .get(&maint_computer)
                .is_none(),
            "maintenance registration cleared the stale rejection"
        );
    }

    #[test]
    fn desktop_handoff_settles_on_installing_and_queued_timeout_fails() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, _outgoing) = connect_full(
            &links,
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::DesktopApp),
            ),
        );
        links
            .dispatch_update(computer, apply_update_frame("desktop-fast"))
            .unwrap();
        assert!(links.report_update_progress(
            computer,
            "desktop-fast",
            progress(UpdateStage::Installing, None),
        ));
        let tracked = links.tracked_update(computer).unwrap();
        assert!(
            tracked.handed_off && tracked.is_settled(),
            "DesktopApp hands off immediately at Installing"
        );

        // An unacknowledged DesktopApp update that times out in Queued fails
        // instead of claiming it was handed to the Desktop shell.
        links
            .dispatch_update(computer, apply_update_frame("desktop-silent"))
            .unwrap();
        links
            .updates
            .lock()
            .unwrap()
            .get_mut(&computer)
            .unwrap()
            .last_progress_at =
            std::time::Instant::now() - UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1);
        let tracked = links.tracked_update(computer).unwrap();
        assert!(!tracked.handed_off);
        assert_eq!(tracked.progress.stage, UpdateStage::Failed);
    }

    #[tokio::test]
    async fn sweep_timeouts_notice_release_missing_capability_and_forget_maintenance_writer() {
        let links = ComputerLinks::new();
        links.use_fast_timeouts_for_test();
        let computer = Id::new();
        {
            let mut updates = links.updates.lock().unwrap();
            updates.insert(
                computer,
                TrackedUpdate {
                    request_id: "ask-timeout".to_owned(),
                    target_version: neha::build_info::APP_VERSION.to_owned(),
                    target_build_id: None,
                    started_at: std::time::Instant::now()
                        - UPDATE_REPORT_TIMEOUT
                        - std::time::Duration::from_secs(2),
                    last_progress_at: std::time::Instant::now()
                        - UPDATE_REPORT_TIMEOUT
                        - std::time::Duration::from_secs(1),
                    progress: progress(UpdateStage::Queued, None),
                    desktop_app: false,
                    handed_off: false,
                },
            );
        }
        let mut changes = links.changes.subscribe();
        links.sweep_update_timeouts();
        assert_eq!(changes.try_recv().ok(), Some(computer));
        assert_eq!(
            links.tracked_update(computer).unwrap().progress.stage,
            UpdateStage::Failed
        );

        // Releasing an undelivered notice lets the next reconnect claim it.
        let blocked = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let maintenance = links
            .register_maintenance(
                blocked,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .unwrap();
        let (version, build_id) = links.claim_update_notice(blocked).unwrap();
        assert!(links.claim_update_notice(blocked).is_none());
        links.release_update_notice(blocked, &version, build_id.as_deref());
        assert!(links.claim_update_notice(blocked).is_some());

        // `forget()` waits for an active maintenance writer to stop.
        maintenance.mark_writer_running();
        let mut closing = maintenance.closed_signal();
        let maintenance_task = Arc::clone(&maintenance);
        let stopper = tokio::spawn(async move {
            let _ = closing.wait_for(|closed| *closed).await;
            maintenance_task.mark_writer_stopped();
        });
        assert!(links.forget(blocked).await);
        stopper.await.unwrap();

        // A timed-out `forget()` retains the maintenance link in
        // `stopping_maintenance` until the writer finishes, then
        // `remove_maintenance()` clears it immediately so deleted Computers do
        // not accumulate.
        let stalled = Id::new();
        let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
        let stalled_link = links
            .register_maintenance(
                stalled,
                MAINTENANCE_PROTOCOL_MIN_VERSION,
                metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
                frames,
            )
            .unwrap();
        stalled_link.mark_writer_running();
        assert!(!links.forget(stalled).await);
        assert!(
            links
                .stopping_maintenance
                .lock()
                .unwrap()
                .contains_key(&stalled),
            "timed-out forget must retain the stopping maintenance entry for retries"
        );
        stalled_link.mark_writer_stopped();
        links.remove_maintenance(&stalled_link);
        assert!(
            !links
                .stopping_maintenance
                .lock()
                .unwrap()
                .contains_key(&stalled),
            "remove_maintenance after writer stop must clear stopping_maintenance"
        );

        // Missing `coding_conversation` capability still surfaces UpdateAvailable
        // even when app_version and channel match.
        let partial = Id::new();
        let mut partial_meta = metadata(
            Some(neha::build_info::APP_VERSION),
            neha::build_info::build_id(),
            Some(ComputerUpdateCapability::OneClick),
        );
        partial_meta.capabilities.clear();
        partial_meta.reported_channel_version = Some(CHANNEL_VERSION);
        // Channel 30 has all UI-visible features but lacks `coding_conversation`
        // unless advertised explicitly.
        let (_link, _outgoing) = connect_full(&links, partial, 30, partial_meta);
        let info = links.update_info(partial).unwrap();
        assert!(info.missing_capabilities.is_empty());
        assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
    }

    /// Every channel helper sends the exact frame its former call site built,
    /// so a Computer sees the same bytes after the move into Tier 2.
    #[test]
    fn channel_helpers_send_the_exact_frames() {
        use crate::computer_channel::ComputerChannel;

        let links = ComputerLinks::new();
        let computer = Id::new();
        let (_link, mut outgoing) =
            connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());
        let channel: ComputerChannel<'_> = links.channel(computer).expect("an online link");
        assert!(channel.close_screen("screen-1"));
        assert!(channel.stop_process_scope("bot", Some("owner"), None));
        assert!(channel.stop_process_run("bot", "run-7"));
        let first = outgoing.try_recv().unwrap();
        let second = outgoing.try_recv().unwrap();
        let third = outgoing.try_recv().unwrap();
        assert_eq!(
            first,
            HostFrame::ScreenClose {
                session: "screen-1".to_owned()
            }
        );
        assert_eq!(
            second,
            HostFrame::ProcessStopScope {
                bot: "bot".to_owned(),
                owner_key: Some("owner".to_owned()),
                session: None,
            }
        );
        assert_eq!(
            third,
            HostFrame::ProcessStopRun {
                bot: "bot".to_owned(),
                run: "run-7".to_owned(),
            }
        );
    }

    /// A silent Computer answers a listing with `None` once the channel's
    /// frame timeout passes, and a refused listing parses as `None` too.
    #[tokio::test(start_paused = true)]
    async fn a_silent_or_refusing_computer_lists_no_processes() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (link, mut outgoing) =
            connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());
        let channel = links.channel(computer).expect("an online link");

        // The Computer stays silent: the listing gives up at the frame timeout.
        let timeout = links.frame_timeout();
        let listing = channel.list_processes("bot", "run", None, false);
        tokio::pin!(listing);
        let frame = tokio::select! {
            _ = &mut listing => panic!("the listing cannot finish before it asks"),
            frame = outgoing.recv() => frame.unwrap(),
        };
        assert!(
            matches!(
                &frame,
                HostFrame::ProcessList { bot, run, owner_key: None, include_all_background: false, .. }
                    if bot == "bot" && run == "run"
            ),
            "the listing asks for the Run's own sessions: {frame:?}"
        );
        tokio::time::advance(timeout).await;
        assert!(listing.await.is_none(), "a silent Computer lists nothing");
        // Giving up cancels the request on the Computer too.
        assert!(matches!(
            outgoing.recv().await,
            Some(HostFrame::Cancel { .. })
        ));

        // A Computer that refuses the listing answers with a failure.
        let listing = channel.list_processes("bot", "run", None, false);
        tokio::pin!(listing);
        let frame = tokio::select! {
            _ = &mut listing => panic!("the listing cannot finish before it asks"),
            frame = outgoing.recv() => frame.unwrap(),
        };
        let HostFrame::ProcessList { id, .. } = frame else {
            panic!("the listing asks with a ProcessList frame: {frame:?}");
        };
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha::computer::ActionResult {
                    status: ActionStatus::Failed,
                    output: ToolOutput::full(""),
                    error: Some("refused".to_owned()),
                    usage: Box::new(neha::usage::Usage::default()),
                },
                picture: None,
                ui_preview: None,
            },
        );
        assert!(listing.await.is_none(), "a refusal lists nothing");

        // A succeeded listing parses its sessions.
        let listing = channel.list_processes("bot", "run", None, false);
        tokio::pin!(listing);
        let frame = tokio::select! {
            _ = &mut listing => panic!("the listing cannot finish before it asks"),
            frame = outgoing.recv() => frame.unwrap(),
        };
        let HostFrame::ProcessList { id, .. } = frame else {
            panic!("the listing asks with a ProcessList frame: {frame:?}");
        };
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha::computer::ActionResult {
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full(r#"{"sessions":[]}"#),
                    error: None,
                    usage: Box::new(neha::usage::Usage::default()),
                },
                picture: None,
                ui_preview: None,
            },
        );
        assert_eq!(
            listing.await.unwrap(),
            neha_computer::ProcessListReply::default()
        );
    }

    /// A permission request times out after its own bound and returns the
    /// Computer's answer when one arrives.
    #[tokio::test(start_paused = true)]
    async fn a_permission_request_waits_for_its_bound() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let (link, mut outgoing) =
            connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());
        let channel = links.channel(computer).expect("an online link");
        let timeout = crate::computer_channel::PERMISSION_REQUEST_TIMEOUT;
        assert_eq!(timeout, std::time::Duration::from_secs(35));

        let request = channel.request_permission("accessibility", true);
        tokio::pin!(request);
        let frame = tokio::select! {
            _ = &mut request => panic!("the request cannot finish before it asks"),
            frame = outgoing.recv() => frame.unwrap(),
        };
        assert!(
            matches!(
                &frame,
                HostFrame::PermissionRequest { permission, open_settings: true, .. }
                    if permission == "accessibility"
            ),
            "the request asks for the permission and to open Settings: {frame:?}"
        );
        tokio::time::advance(timeout).await;
        assert!(request.await.is_none(), "a silent Computer times out");
        assert!(matches!(
            outgoing.recv().await,
            Some(HostFrame::Cancel { .. })
        ));

        let request = channel.request_permission("screen_recording", false);
        tokio::pin!(request);
        let frame = tokio::select! {
            _ = &mut request => panic!("the request cannot finish before it asks"),
            frame = outgoing.recv() => frame.unwrap(),
        };
        let HostFrame::PermissionRequest {
            id,
            permission,
            open_settings: false,
        } = frame
        else {
            panic!("the request asks with a PermissionRequest frame: {frame:?}");
        };
        assert_eq!(permission, "screen_recording");
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha::computer::ActionResult {
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full(""),
                    error: None,
                    usage: Box::new(neha::usage::Usage::default()),
                },
                picture: None,
                ui_preview: None,
            },
        );
        assert!(matches!(request.await, Some(Answer::ActionResult { .. })));
    }

    /// Windows `app_windows` records carry `canonical_app_id` (e.g. `chrome.exe`)
    /// without a macOS `bundle_id`. A following `app_observe` must preserve that
    /// `canonical_app_id`, and reassigning `app-1` to another app must evict its
    /// stale windows and observations. Also `"target": null` in `actions[]` is
    /// skipped rather than blocking resolution from a later step.
    #[test]
    fn windows_canonical_id_preserved_and_reused_app_ref_evicts_stale_refs() {
        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let (_link, _outgoing) =
            connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());

        let windows_json = serde_json::json!([
            {
                "app": "app-1",
                "window_id": "w1",
                "app_name": "Google Chrome",
                "title": "Dashboard",
                "canonical_app_id": "chrome.exe",
            }
        ])
        .to_string();
        links.record_app_windows(computer, bot, &windows_json);
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Google Chrome)  window: w1  snapshot: obs-1\n[e1] button \"Save\"",
        );

        let resolved = links
            .resolve_app_target(
                computer,
                bot,
                &serde_json::json!({
                    "actions": [
                        {"kind": "wait", "ms": 10, "target": null},
                        {"kind": "click", "target": "@obs-1:e1"}
                    ]
                }),
            )
            .expect("must resolve past null target to obs-1");
        assert_eq!(resolved.canonical_app_id, "chrome.exe");
        assert_eq!(resolved.app_name, "Google Chrome");
        assert_eq!(resolved.window_title.as_deref(), Some("Dashboard"));

        // Reassign `app-1` to a different canonical app: stale `w1` and `obs-1`
        // must be evicted so they can no longer resolve to the new app.
        let reassigned_json = serde_json::json!([
            {
                "app": "app-1",
                "window_id": "w2",
                "app_name": "Notepad",
                "title": "notes.txt",
                "canonical_app_id": "notepad.exe",
            }
        ])
        .to_string();
        links.record_app_windows(computer, bot, &reassigned_json);
        assert!(
            links
                .resolve_app_target(
                    computer,
                    bot,
                    &serde_json::json!({"actions": [{"kind": "click", "target": "@obs-1:e1"}]}),
                )
                .is_none(),
            "stale obs-1 must be evicted when app-1 changes canonical_app_id"
        );
        let new_resolved = links
            .resolve_app_target(computer, bot, &serde_json::json!({"window": "w2"}))
            .expect("new window w2 resolves to Notepad");
        assert_eq!(new_resolved.canonical_app_id, "notepad.exe");
    }
}
