//! Remote update tracking, maintenance channels, and handshake version metadata
//! for Local Computers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use neha::computer::{
    ChannelCapabilities, DesktopPowerState, REMOTE_UPDATE_CAPABILITY, classify_computer_build,
};
use neha::id::Id;
use neha_computer::channel::{CHANNEL_VERSION, HostFrame};
use neha_computer::{
    ComputerFeature, ComputerUpdateCapability, ComputerUpdateProgress, ComputerUpdateStatus,
    UpdateStage, UpdateUnavailableReason,
};
use tokio::sync::{mpsc, watch};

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
    /// The background-process limit the Computer declared in its Hello.
    pub max_background_processes: Option<usize>,
    /// Whether the limit is pinned by the Computer's launch option.
    pub max_background_processes_pinned: Option<bool>,
    /// Whether a Desktop installs updates automatically when idle.
    pub desktop_auto_install: Option<bool>,
    /// The Desktop's device-local power tiers, when it reported them.
    pub desktop_power: Option<DesktopPowerState>,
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
    /// Whether the Desktop shell accepted the request to install once ready.
    pub remote_install: bool,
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
pub(super) fn settle_if_timed_out(tracked: &mut TrackedUpdate, now: Instant) -> bool {
    if tracked.is_settled()
        || now.saturating_duration_since(tracked.last_progress_at) < UPDATE_REPORT_TIMEOUT
    {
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

/// Reconciles a tracked update map entry with the channel a Computer just
/// opened.
pub(super) fn reconcile_update_in(
    updates: &mut HashMap<Id, TrackedUpdate>,
    computer: Id,
    info: &ComputerUpdateInfo,
) {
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
                    "the Computer reconnected on its previous version after restarting".to_owned(),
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
/// It is not a [`super::ComputerLink`]: no action, file request, or Run can
/// reach a Computer through it. The Space sends heartbeats and (in later
/// releases) update frames on it, and the Computer answers pings.
pub struct MaintenanceLink {
    /// The Computer this maintenance channel serves.
    pub(super) computer: Id,
    /// The channel version this Computer negotiated in its Hello.
    version: u32,
    /// The version metadata its Hello declared.
    pub(super) metadata: HelloMetadata,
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
    pub(super) fn new(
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
pub(super) fn space_target() -> (String, Option<String>) {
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
pub(super) fn full_update_info(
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
pub(super) fn update_required_info(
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
pub(super) fn rejection_update_info(rejection: &ComputerRejection) -> ComputerUpdateInfo {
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
                    max_background_processes: None,
                    max_background_processes_pinned: None,
                    desktop_auto_install: None,
                    desktop_power: None,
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

/// The most distinct update targets remembered for push deduplication.
pub(super) const MAX_UPDATE_NOTICES: usize = 1024;

/// One `(Computer, target version, target build)` push already delivered.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct UpdateNoticeKey {
    pub(super) computer: Id,
    pub(super) target_version: String,
    pub(super) target_build_id: Option<String>,
}

/// A bounded in-process record of the update pushes already delivered.
#[derive(Default)]
pub(super) struct UpdateNotices {
    seen: HashSet<UpdateNoticeKey>,
    order: VecDeque<UpdateNoticeKey>,
}

impl UpdateNotices {
    /// Records one target, returning whether it is new, and evicts the oldest
    /// entries past [`MAX_UPDATE_NOTICES`].
    pub(super) fn claim(&mut self, key: UpdateNoticeKey) -> bool {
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
    pub(super) fn release(&mut self, key: &UpdateNoticeKey) {
        if self.seen.remove(key) {
            self.order.retain(|entry| entry != key);
        }
    }

    /// Forgets every target for one Computer, after a revoke or deletion.
    pub(super) fn remove_computer(&mut self, computer: Id) {
        self.seen.retain(|key| key.computer != computer);
        self.order.retain(|key| key.computer != computer);
    }
}
