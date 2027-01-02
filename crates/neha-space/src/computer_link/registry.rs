//! Process-local registry of every connected Computer channel ([`ComputerLinks`])
//! and its connection, maintenance, update, and disconnect lifecycle.
//!
//! All mutable registry maps and configuration values sit behind one cohesive
//! [`RegistryState`] mutex so multi-field transitions (`connect_with_hello`,
//! `register_maintenance`, `record_rejection`, `clear_metadata`,
//! `close_channels`, `update_info`, `dispatch_update`) commit atomically with
//! zero torn snapshots. `RegistryState` is never held across `.await`, and
//! never held while calling into a [`ComputerLink`] mutex or broadcasting
//! notifications.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::clock::{Clock, ClockExt as _};
use neha::computer::{
    APP_AUTH_CAPABILITY, CODING_CONVERSATION_CAPABILITY, COMPUTER_MCP_CAPABILITY,
    FILE_EDIT_WINDOW_CAPABILITY, REMOTE_UPDATE_CAPABILITY, ResolvedAppTarget,
};
use neha::id::Id;
use neha_computer::channel::{HostFrame, McpServerInfo, McpToolInfo, PlatformOs};
use neha_computer::{
    ActionStatus, ComputerUpdateCapability, ComputerUpdateProgress, ComputerUpdateStatus,
    UpdateStage,
};
use tokio::sync::{mpsc, watch};

use super::updates::{
    ComputerRejection, ComputerUpdateInfo, HelloMetadata, MaintenanceLink, TrackedUpdate,
    UpdateDispatchRefusal, UpdateNoticeKey, UpdateNotices, full_update_info, reconcile_update_in,
    rejection_update_info, settle_if_timed_out, space_target, update_required_info,
};
use super::{
    AccessCapabilities, COMPUTER_HELLO_TIMEOUT, ComputerLink, FRAME_TIMEOUT,
    PROCESS_SESSION_SWEEP_INTERVAL, SCREEN_GEOMETRY_TIMEOUT, ScreenDeclaration,
};

/// The capabilities one Computer's last handshake declared.
///
/// Kept across transient disconnects so prompts and tool schemas stay stable
/// while a Local Computer reconnects; cleared only when the Computer is
/// removed or revoked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CachedComputerCapabilities {
    pub(super) supports_local_control: bool,
    pub(super) has_app_driver: bool,
    pub(super) local_office_python: Option<String>,
    pub(super) file_edit_window: bool,
    pub(super) reported_workspace: Option<String>,
}

/// Cohesive in-memory registry state for [`ComputerLinks`].
#[derive(Default)]
pub(super) struct RegistryState {
    pub(super) links: HashMap<Id, Arc<ComputerLink>>,
    pub(super) maintenance_links: HashMap<Id, Arc<MaintenanceLink>>,
    pub(super) stopping: HashMap<Id, Arc<ComputerLink>>,
    pub(super) stopping_maintenance: HashMap<Id, Arc<MaintenanceLink>>,
    pub(super) access: HashMap<Id, AccessCapabilities>,
    pub(super) capabilities: HashMap<Id, CachedComputerCapabilities>,
    pub(super) origins: HashMap<Id, String>,
    pub(super) read_isolation: HashMap<Id, neha_computer::channel::ReadIsolationReport>,
    pub(super) max_background_processes: HashMap<Id, usize>,
    pub(super) max_background_processes_pinned: HashMap<Id, bool>,
    pub(super) desktop_auto_install: HashMap<Id, bool>,
    pub(super) desktop_power: HashMap<Id, neha::computer::DesktopPowerState>,
    pub(super) last_rejection: HashMap<Id, ComputerRejection>,
    pub(super) update_notices: UpdateNotices,
    pub(super) updates: HashMap<Id, TrackedUpdate>,
    pub(super) public_host: Option<String>,
    pub(super) worker_space_url: Option<String>,
}

impl RegistryState {
    /// Removes all cached handshake and update metadata for `computer` while
    /// keeping live working/maintenance links out of band so callers can close
    /// or clear them outside the lock.
    fn clear_computer_metadata(&mut self, computer: Id) {
        self.access.remove(&computer);
        self.capabilities.remove(&computer);
        self.origins.remove(&computer);
        self.read_isolation.remove(&computer);
        self.max_background_processes.remove(&computer);
        self.max_background_processes_pinned.remove(&computer);
        self.desktop_auto_install.remove(&computer);
        self.desktop_power.remove(&computer);
        self.last_rejection.remove(&computer);
        self.update_notices.remove_computer(computer);
        self.updates.remove(&computer);
    }

    /// Computes one Computer's update info and settles any expired update
    /// timeout, returning `(info, settled_now)` under the single registry lock.
    fn compute_update_info(
        &mut self,
        computer: Id,
        now: Instant,
    ) -> (Option<ComputerUpdateInfo>, bool) {
        let channel = if let Some(link) = self.links.get(&computer) {
            Some(full_update_info(
                &link.metadata,
                link.channel_version(),
                link.capabilities(),
            ))
        } else if let Some(link) = self.maintenance_links.get(&computer) {
            Some(update_required_info(&link.metadata, link.capabilities()))
        } else {
            self.last_rejection
                .get(&computer)
                .map(rejection_update_info)
        };
        let settled_now = self
            .updates
            .get_mut(&computer)
            .is_some_and(|tracked| settle_if_timed_out(tracked, now));
        let Some(tracked) = self.updates.get(&computer).cloned() else {
            return (channel, settled_now);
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
        (Some(info), settled_now)
    }
}

/// Stores or clears the background-process limit a greeting declared.
///
/// A greeting from an older daemon omits the fields, so any value cached from
/// an earlier build of the same Computer is cleared instead of lingering.
fn store_background_limit_metadata(
    state: &mut RegistryState,
    computer: Id,
    limit: Option<usize>,
    pinned: Option<bool>,
) {
    match limit {
        Some(limit) => {
            state.max_background_processes.insert(computer, limit);
        }
        None => {
            state.max_background_processes.remove(&computer);
        }
    }
    match pinned {
        Some(pinned) => {
            state
                .max_background_processes_pinned
                .insert(computer, pinned);
        }
        None => {
            state.max_background_processes_pinned.remove(&computer);
        }
    }
}

/// Stores or clears the Desktop auto-install preference a greeting declared.
///
/// A CLI Local Computer, a Hosted Worker, or an older Desktop omits the
/// field, so any value cached from an earlier build of the same Computer is
/// cleared instead of lingering.
fn store_desktop_auto_install_metadata(
    state: &mut RegistryState,
    computer: Id,
    auto_install: Option<bool>,
) {
    match auto_install {
        Some(auto_install) => {
            state.desktop_auto_install.insert(computer, auto_install);
        }
        None => {
            state.desktop_auto_install.remove(&computer);
        }
    }
}

/// Stores or clears the Desktop power tiers a greeting declared.
fn store_desktop_power_metadata(
    state: &mut RegistryState,
    computer: Id,
    desktop_power: Option<neha::computer::DesktopPowerState>,
) {
    match desktop_power {
        Some(power) => {
            state.desktop_power.insert(computer, power);
        }
        None => {
            state.desktop_power.remove(&computer);
        }
    }
}

/// Every Computer channel a Space has, by Computer.
pub struct ComputerLinks {
    /// All synchronous in-memory registry tables and configuration.
    pub(super) state: Mutex<RegistryState>,
    /// Invalidates live views without writing runtime observations to the record.
    pub(super) changes: tokio::sync::broadcast::Sender<Id>,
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
    /// Serializes channel registration with a Local Computer revocation.
    ///
    /// A handshake holds this from its final token check through publishing
    /// its link; a revoke holds it from deleting the token through closing the
    /// link. A channel can therefore be before the revoke or after it, never
    /// register behind its back.
    revocations: tokio::sync::Mutex<()>,
    /// The Space-wide request counter; every request on every channel uses it.
    next_id: Arc<AtomicU64>,
    /// The clock used for update progress timeouts, MCP cooldowns, and link timeouts.
    clock: Arc<dyn Clock>,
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
        self.state
            .lock()
            .map(|state| state.links.len())
            .unwrap_or(0)
    }

    /// Builds a Space with no connected Computer.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(Arc::new(crate::clock::SystemClock))
    }

    /// Builds a Space with no connected Computer using `clock`.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            state: Mutex::new(RegistryState::default()),
            changes: tokio::sync::broadcast::Sender::new(512),
            channel_changes: tokio::sync::broadcast::Sender::new(512),
            background_changes: tokio::sync::broadcast::Sender::new(512),
            hosted_workers: false,
            revocations: tokio::sync::Mutex::new(()),
            next_id: Arc::new(AtomicU64::new(1)),
            clock,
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
        }
    }

    /// Returns this Space's clock.
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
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
        Self::with_hosted_workers_and_clock(Arc::new(crate::clock::SystemClock))
    }

    /// Builds a Space whose Hosted Computers are worker-backed using `clock`.
    #[must_use]
    pub fn with_hosted_workers_and_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            hosted_workers: true,
            ..Self::with_clock(clock)
        }
    }

    /// Records the public Host a worker-backed Computer sends.
    pub fn set_public_host(&self, host: Option<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.public_host = host.filter(|host| !host.trim().is_empty());
        }
    }

    /// Returns the public Host a worker-backed Computer sends.
    #[must_use]
    pub fn public_host(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.public_host.clone())
    }

    /// Records the origin worker-backed Hosted Computers send for this Space.
    pub fn set_worker_space_url(&self, url: Option<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.worker_space_url = url.filter(|url| !url.trim().is_empty());
        }
    }

    /// Returns the origin worker-backed Hosted Computers send for this Space.
    #[must_use]
    pub fn worker_space_url(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.worker_space_url.clone())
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
            .map(|link| link.screen_snapshot())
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
        if let Some(link) = self.link(computer) {
            return link.supports_local_control();
        }
        self.state
            .lock()
            .expect("computer links lock")
            .capabilities
            .get(&computer)
            .is_some_and(|capabilities| capabilities.supports_local_control)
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
        if kind != "local" {
            return false;
        }
        if let Some(link) = self.link(computer) {
            return link.has_app_driver();
        }
        self.state
            .lock()
            .expect("computer links lock")
            .capabilities
            .get(&computer)
            .is_some_and(|capabilities| capabilities.has_app_driver)
    }

    /// Returns whether one operating-system permission is granted on
    /// `computer`, or `None` when the Computer has no live channel.
    #[must_use]
    pub fn permission_granted(&self, computer: Id, kind: &str) -> Option<bool> {
        self.link(computer)?.permission_granted(kind)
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
        desktop_power: Option<neha::computer::DesktopPowerState>,
    ) {
        let permissions_changed = link.update_permissions(permissions);
        let current = self
            .link(link.computer)
            .is_some_and(|current| Arc::ptr_eq(&current, link));
        if !current {
            return;
        }
        let power_changed = match desktop_power {
            Some(power) => {
                let mut state = self.state.lock().expect("computer links lock");
                if state.desktop_power.get(&link.computer) == Some(&power) {
                    false
                } else {
                    state.desktop_power.insert(link.computer, power);
                    true
                }
            }
            None => {
                let mut state = self.state.lock().expect("computer links lock");
                state.desktop_power.remove(&link.computer).is_some()
            }
        };
        if permissions_changed || power_changed {
            self.notify_change(link.computer);
        }
    }

    /// Evaluates the connected Local Computer's application-control readiness.
    fn app_control_state(&self, computer: Id) -> Result<(), &'static str> {
        let Some(link) = self.link(computer) else {
            return Err("offline");
        };
        link.app_control_readiness()
    }

    /// Whether the connected Local Computer currently offers application control.
    pub fn app_control(&self, computer: Id, kind: &str) -> bool {
        kind == "local" && self.app_control_state(computer).is_ok()
    }

    /// Why a Local Computer does not currently offer application control
    /// (`"offline"`, `"unsupported"`, `"permission_required"`,
    /// `"desktop_locked"`, or `"disabled"` when the channel itself is ready).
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
        self.state
            .lock()
            .expect("computer links lock")
            .links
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
        self.state
            .lock()
            .expect("computer links lock")
            .links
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
            super::Answer::ActionResult { result, .. }
                if result.status == ActionStatus::Succeeded =>
            {
                let reply: neha_computer::ProcessReply = serde_json::from_str(&result.output.text)
                    .map_err(|error| {
                        format!("the Computer answered an invalid process reply: {error}")
                    })?;
                Ok(reply.conversation)
            }
            super::Answer::ActionResult { result, .. } => Err(format!(
                "the Computer could not read the conversation: {}",
                result.output.text
            )),
            super::Answer::Failed(message) => Err(message),
            super::Answer::Gone(message) => Err(format!(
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
        self.state
            .lock()
            .expect("computer links lock")
            .access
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
        self.state
            .lock()
            .expect("computer links lock")
            .read_isolation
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
        self.state
            .lock()
            .expect("computer links lock")
            .origins
            .get(&computer)
            .cloned()
    }

    /// Returns the managed office Python interpreter a Local Computer's
    /// greeting reported, when the Host accepts the path.
    ///
    /// A live channel answers from its own greeting; a transient disconnect
    /// falls back to the last handshake's value, while a removed or revoked
    /// Computer clears it. A non-Local Computer or a greeting without the
    /// field answers `None`.
    #[must_use]
    pub fn local_office_python(&self, computer: Id) -> Option<String> {
        if let Some(link) = self.link(computer) {
            return link.office_python();
        }
        self.state
            .lock()
            .expect("computer links lock")
            .capabilities
            .get(&computer)
            .and_then(|capabilities| capabilities.local_office_python.clone())
    }

    /// Records the working directory a Computer reported in its greeting.
    ///
    /// The value is stored on the live link and cached with the handshake
    /// capabilities so a transient Local disconnect keeps the same prompt
    /// directory until the next greeting or metadata removal.
    pub(crate) fn set_reported_workspace(
        &self,
        link: &Arc<ComputerLink>,
        workspace: Option<String>,
    ) {
        link.set_reported_workspace(workspace);
        let cached = link.reported_workspace();
        if let Some(capabilities) = self
            .state
            .lock()
            .expect("computer links lock")
            .capabilities
            .get_mut(&link.computer)
        {
            capabilities.reported_workspace = cached;
        }
    }

    /// Returns the working directory a Computer last reported in its greeting.
    ///
    /// A live channel answers from its own greeting; a transient disconnect
    /// falls back to the last handshake's value, while a removed or revoked
    /// Computer clears it.
    #[must_use]
    pub fn reported_workspace(&self, computer: Id) -> Option<String> {
        if let Some(link) = self.link(computer) {
            return link.reported_workspace();
        }
        self.state
            .lock()
            .expect("computer links lock")
            .capabilities
            .get(&computer)
            .and_then(|capabilities| capabilities.reported_workspace.clone())
    }

    /// Returns whether the Computer last declared support for the file edit
    /// window capability (`edit_file` and `read_file` `offset`/`limit`).
    ///
    /// A live channel answers from its negotiated capabilities; a transient
    /// disconnect falls back to the last handshake's value. `None` means this
    /// Space process has never observed a handshake, so callers keep their
    /// original default.
    #[must_use]
    pub fn supports_file_edit_window(&self, computer: Id) -> Option<bool> {
        if let Some(link) = self.link(computer) {
            return Some(link.has_capability(FILE_EDIT_WINDOW_CAPABILITY));
        }
        self.state
            .lock()
            .expect("computer links lock")
            .capabilities
            .get(&computer)
            .map(|capabilities| capabilities.file_edit_window)
    }

    /// Returns the last background-process limit one Computer declared.
    ///
    /// A transient disconnect preserves the last declared value; a revoked or
    /// deleted Computer clears it, and an older daemon that never reported a
    /// limit answers `None`.
    #[must_use]
    pub fn max_background_processes(&self, computer: Id) -> Option<usize> {
        self.state
            .lock()
            .expect("computer links lock")
            .max_background_processes
            .get(&computer)
            .copied()
    }

    /// Returns whether one Computer's last declared limit is pinned.
    #[must_use]
    pub fn max_background_processes_pinned(&self, computer: Id) -> Option<bool> {
        self.state
            .lock()
            .expect("computer links lock")
            .max_background_processes_pinned
            .get(&computer)
            .copied()
    }

    /// Returns the Desktop auto-install preference one Computer last declared.
    ///
    /// A transient disconnect preserves the last declared value; a revoked or
    /// deleted Computer clears it, and a CLI Local Computer or an older
    /// Desktop that never reported it answers `None`.
    #[must_use]
    pub fn desktop_auto_install(&self, computer: Id) -> Option<bool> {
        self.state
            .lock()
            .expect("computer links lock")
            .desktop_auto_install
            .get(&computer)
            .copied()
    }

    /// Returns the Desktop power tiers one Computer last declared.
    ///
    /// A transient disconnect preserves the last declared value; a revoked or
    /// deleted Computer clears it, and a CLI Local Computer or an older
    /// Desktop that never reported it answers `None`.
    #[must_use]
    pub fn desktop_power(&self, computer: Id) -> Option<neha::computer::DesktopPowerState> {
        self.state
            .lock()
            .expect("computer links lock")
            .desktop_power
            .get(&computer)
            .copied()
    }

    /// Records a background-process limit the Computer acknowledged.
    pub(crate) fn set_max_background_processes(&self, computer: Id, limit: usize) {
        self.state
            .lock()
            .expect("computer links lock")
            .max_background_processes
            .insert(computer, limit);
        self.notify_change(computer);
    }

    /// Returns the active `update_only` maintenance channel of one Computer.
    #[must_use]
    pub fn maintenance_link(&self, computer: Id) -> Option<Arc<MaintenanceLink>> {
        self.state
            .lock()
            .expect("computer links lock")
            .maintenance_links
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
        let declared_limit = metadata.max_background_processes;
        let declared_pinned = metadata.max_background_processes_pinned;
        let declared_auto_install = metadata.desktop_auto_install;
        let declared_desktop_power = metadata.desktop_power;
        let link = Arc::new(MaintenanceLink::new(computer, version, metadata, frames));
        let info = update_required_info(&link.metadata, link.capabilities());
        let previous = {
            let mut state = self.state.lock().expect("computer links lock");
            if state.links.contains_key(&computer) {
                return None;
            }
            let previous = state.maintenance_links.insert(computer, Arc::clone(&link));
            store_background_limit_metadata(&mut state, computer, declared_limit, declared_pinned);
            store_desktop_auto_install_metadata(&mut state, computer, declared_auto_install);
            store_desktop_power_metadata(&mut state, computer, declared_desktop_power);
            // A live maintenance channel supersedes any older recorded refusal and
            // reconciles an in-flight update that restarted back onto this version.
            state.last_rejection.remove(&computer);
            reconcile_update_in(&mut state.updates, computer, &info);
            previous
        };
        if let Some(previous) = previous {
            previous.close();
        }
        self.notify_change(computer);
        Some(link)
    }

    /// Removes a maintenance channel when it is still the Computer's current
    /// one, and closes it.
    pub(crate) fn remove_maintenance(&self, link: &Arc<MaintenanceLink>) -> bool {
        let writer_stopped = link.is_writer_stopped();
        let current = {
            let mut state = self.state.lock().expect("computer links lock");
            let current = state
                .maintenance_links
                .get(&link.computer)
                .is_some_and(|current| Arc::ptr_eq(current, link));
            if current {
                state.maintenance_links.remove(&link.computer);
            }
            if writer_stopped
                && state
                    .stopping_maintenance
                    .get(&link.computer)
                    .is_some_and(|current| Arc::ptr_eq(current, link))
            {
                state.stopping_maintenance.remove(&link.computer);
            }
            current
        };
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
            let mut state = self.state.lock().expect("computer links lock");
            if state.links.contains_key(&computer)
                || state.maintenance_links.contains_key(&computer)
            {
                return;
            }
            state.last_rejection.insert(computer, rejection);
            if let Some(tracked) = state.updates.get_mut(&computer)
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
        let now = self.clock.monotonic_now();
        let (info, settled_now) = self
            .state
            .lock()
            .expect("computer links lock")
            .compute_update_info(computer, now);
        if settled_now {
            self.notify_change(computer);
        }
        info
    }

    /// Claims the one push for a Computer that is currently blocked on an
    /// update, returning the target when this target was never announced.
    ///
    /// The notice is keyed by `(computer, target_version, target_build_id)`.
    /// A working channel that later comes online does not clear the key, so a
    /// Computer that falls back to the same target is not announced twice;
    /// revoking or deleting the Computer clears its keys.
    pub(crate) fn claim_update_notice(&self, computer: Id) -> Option<(String, Option<String>)> {
        let now = self.clock.monotonic_now();
        let (claimed, settled_now) = {
            let mut state = self.state.lock().expect("computer links lock");
            let (info, settled_now) = state.compute_update_info(computer, now);
            let claimed = info.and_then(|info| {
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
                state
                    .update_notices
                    .claim(key)
                    .then_some((target_version, target_build_id))
            });
            (claimed, settled_now)
        };
        if settled_now {
            self.notify_change(computer);
        }
        claimed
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
        self.state
            .lock()
            .expect("computer links lock")
            .update_notices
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
        mut frame: HostFrame,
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
        enum DispatchChannel {
            Working(Arc<ComputerLink>),
            Maintenance(Arc<MaintenanceLink>),
        }
        // Check online state, capability, and in-flight update CAS in one
        // atomic registry lock acquisition, then send outside the lock.
        let (channel, previous, remote_install) = {
            let mut state = self.state.lock().expect("computer links lock");
            let (supports_update, channel, desktop_app, remote_install) =
                if let Some(link) = state.links.get(&computer).cloned() {
                    let desktop_app = matches!(
                        link.metadata.update_capability,
                        Some(ComputerUpdateCapability::DesktopApp)
                    );
                    let remote_install = desktop_app
                        && link.has_capability(neha::computer::DESKTOP_REMOTE_INSTALL_CAPABILITY);
                    (
                        link.has_capability(REMOTE_UPDATE_CAPABILITY),
                        DispatchChannel::Working(link),
                        desktop_app,
                        remote_install,
                    )
                } else if let Some(link) = state.maintenance_links.get(&computer).cloned() {
                    let desktop_app = matches!(
                        link.metadata.update_capability,
                        Some(ComputerUpdateCapability::DesktopApp)
                    );
                    let remote_install = desktop_app
                        && link.has_capability(neha::computer::DESKTOP_REMOTE_INSTALL_CAPABILITY);
                    (
                        link.has_capability(REMOTE_UPDATE_CAPABILITY),
                        DispatchChannel::Maintenance(link),
                        desktop_app,
                        remote_install,
                    )
                } else {
                    return Err(UpdateDispatchRefusal::Offline);
                };
            if !supports_update {
                return Err(UpdateDispatchRefusal::DaemonTooOld);
            }
            if state
                .updates
                .get(&computer)
                .is_some_and(|tracked| !tracked.is_settled())
            {
                return Err(UpdateDispatchRefusal::InFlight);
            }
            let now = self.clock.monotonic_now();
            let previous = state.updates.insert(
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
                    remote_install,
                    handed_off: false,
                },
            );
            (channel, previous, remote_install)
        };
        if let HostFrame::ApplyUpdate {
            install_when_ready, ..
        } = &mut frame
        {
            *install_when_ready = remote_install;
        }
        let sent = match channel {
            DispatchChannel::Working(link) => link.notify_reliably(frame),
            DispatchChannel::Maintenance(link) => link.notify(frame),
        };
        if !sent {
            let mut state = self.state.lock().expect("computer links lock");
            if state
                .updates
                .get(&computer)
                .is_some_and(|tracked| tracked.request_id == request_id)
            {
                if let Some(previous) = previous {
                    state.updates.insert(computer, previous);
                } else {
                    state.updates.remove(&computer);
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
        {
            let mut state = self.state.lock().expect("computer links lock");
            match state.updates.get_mut(&computer) {
                Some(tracked) if tracked.request_id == request_id => {
                    let mut progress = progress;
                    let handed_off = tracked.desktop_app
                        && !tracked.remote_install
                        && progress.stage == UpdateStage::Installing;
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
                    tracked.last_progress_at = self.clock.monotonic_now();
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
                    let now = self.clock.monotonic_now();
                    state.updates.insert(
                        computer,
                        TrackedUpdate {
                            request_id: request_id.to_owned(),
                            target_version,
                            target_build_id,
                            started_at: now,
                            last_progress_at: now,
                            progress,
                            desktop_app: false,
                            remote_install: false,
                            handed_off: false,
                        },
                    );
                }
            }
        }
        self.notify_change(computer);
        true
    }

    /// The remote update a Computer is applying or last applied.
    ///
    /// Reading also settles an update whose daemon stopped reporting for
    /// [`super::UPDATE_REPORT_TIMEOUT`]. A temporary disconnect does not settle
    /// it: the engine may still be working through its bounded warmup, idle,
    /// and download path before it reconnects.
    pub(crate) fn tracked_update(&self, computer: Id) -> Option<TrackedUpdate> {
        let now = self.clock.monotonic_now();
        let (tracked, settled_now) = {
            let mut state = self.state.lock().expect("computer links lock");
            let settled_now = state
                .updates
                .get_mut(&computer)
                .is_some_and(|tracked| settle_if_timed_out(tracked, now));
            (state.updates.get(&computer).cloned(), settled_now)
        };
        if settled_now {
            self.notify_change(computer);
        }
        tracked
    }

    /// Settles every tracked update whose reporting deadline has passed and
    /// broadcasts view invalidations for each settled Computer.
    ///
    /// Called periodically by the scheduler so `Ask`-policy Computers also
    /// surface expired updates without waiting for a manual page refresh.
    pub(crate) fn sweep_update_timeouts(&self) {
        let now = self.clock.monotonic_now();
        let settled: Vec<Id> = {
            let mut state = self.state.lock().expect("computer links lock");
            state
                .updates
                .iter_mut()
                .filter_map(|(&computer, tracked)| {
                    settle_if_timed_out(tracked, now).then_some(computer)
                })
                .collect()
        };
        for computer in settled {
            self.notify_change(computer);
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
        self.connect_with_hello_and_office_python(
            computer,
            frames,
            access,
            origin,
            read_isolation,
            screen,
            version,
            connection,
            metadata,
            None,
        )
    }

    /// Registers a Computer's new working channel and the managed office
    /// Python interpreter its greeting reported.
    ///
    /// The handshake's Local capabilities are cached atomically with the link
    /// so a transient disconnect preserves the prompt and tool-schema
    /// decisions the handshake declared.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn connect_with_hello_and_office_python(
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
        office_python: Option<String>,
    ) -> Arc<ComputerLink> {
        let declared_limit = metadata.max_background_processes;
        let declared_pinned = metadata.max_background_processes_pinned;
        let declared_auto_install = metadata.desktop_auto_install;
        let declared_desktop_power = metadata.desktop_power;
        let link = Arc::new(ComputerLink::new(
            computer,
            version,
            access.path_style,
            connection,
            frames,
            screen,
            Arc::clone(&self.next_id),
            Arc::clone(&self.frame_timeout_ms),
            Arc::clone(&self.clock),
            metadata,
        ));
        link.set_office_python(office_python);
        let cached_capabilities = CachedComputerCapabilities {
            supports_local_control: link.supports_local_control(),
            has_app_driver: link.has_app_driver(),
            local_office_python: link.office_python(),
            file_edit_window: link.has_capability(FILE_EDIT_WINDOW_CAPABILITY),
            reported_workspace: link.reported_workspace(),
        };
        let info = full_update_info(&link.metadata, link.channel_version(), link.capabilities());
        let (replaced, maintenance) = {
            let mut state = self.state.lock().expect("computer links lock");
            state.access.insert(computer, access);
            state.capabilities.insert(computer, cached_capabilities);
            store_background_limit_metadata(&mut state, computer, declared_limit, declared_pinned);
            store_desktop_auto_install_metadata(&mut state, computer, declared_auto_install);
            store_desktop_power_metadata(&mut state, computer, declared_desktop_power);
            match origin {
                Some(origin) => {
                    state.origins.insert(computer, origin);
                }
                None => {
                    state.origins.remove(&computer);
                }
            }
            match read_isolation {
                Some(report) => {
                    state.read_isolation.insert(computer, report);
                }
                None => {
                    state.read_isolation.remove(&computer);
                }
            }
            let replaced = state.links.insert(computer, Arc::clone(&link));
            // A working channel supersedes any maintenance channel, clears any
            // recorded refusal, and reconciles any in-flight update atomically.
            let maintenance = state.maintenance_links.remove(&computer);
            state.last_rejection.remove(&computer);
            reconcile_update_in(&mut state.updates, computer, &info);
            (replaced, maintenance)
        };
        if let Some(maintenance) = maintenance {
            maintenance.close();
        }
        if let Some(replaced) = replaced {
            replaced.close();
        }
        self.notify_channel_change(computer);
        link
    }

    /// Removes a channel that stopped and fails its pending requests.
    ///
    /// Returns whether this link was the Computer's current one; a link a
    /// reconnect already replaced leaves the new one in place.
    pub fn disconnect(&self, link: &Arc<ComputerLink>) -> bool {
        let current = {
            let mut state = self.state.lock().expect("computer links lock");
            let current = state
                .links
                .get(&link.computer)
                .is_some_and(|current| Arc::ptr_eq(current, link));
            if current {
                state.links.remove(&link.computer);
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
        let (live_link, maintenance) = {
            let mut state = self.state.lock().expect("computer links lock");
            state.clear_computer_metadata(computer);
            let live_link = state.links.get(&computer).cloned();
            let maintenance = state.maintenance_links.remove(&computer);
            (live_link, maintenance)
        };
        // A removed Computer must not keep offering its managed interpreter
        // or keep a maintenance channel open.
        if let Some(link) = live_link {
            link.set_office_python(None);
        }
        if let Some(maintenance) = maintenance {
            maintenance.close();
        }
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
        // Atomically transition any live links into the stopping tables and
        // clear cached metadata, keeping the links discoverable by Computer id
        // while their writers stop so a retry after a timeout awaits the same
        // completion instead of claiming shutdown succeeded.
        let (link, maintenance) = {
            let mut state = self.state.lock().expect("computer links lock");
            state
                .stopping
                .retain(|_, entry| !*entry.writer_stopped.borrow());
            let link = if let Some(link) = state.stopping.get(&computer).cloned() {
                Some(link)
            } else if let Some(link) = state.links.remove(&computer) {
                state.stopping.insert(computer, Arc::clone(&link));
                Some(link)
            } else {
                None
            };
            state
                .stopping_maintenance
                .retain(|_, entry| !entry.is_writer_stopped());
            let maintenance = if let Some(link) = state.stopping_maintenance.get(&computer).cloned()
            {
                Some(link)
            } else if let Some(link) = state.maintenance_links.remove(&computer) {
                state
                    .stopping_maintenance
                    .insert(computer, Arc::clone(&link));
                Some(link)
            } else {
                None
            };
            if !forget_pairing && link.is_none() && maintenance.is_none() {
                return true;
            }
            state.clear_computer_metadata(computer);
            (link, maintenance)
        };
        let mut all_stopped = true;
        let frame_timeout = self.frame_timeout();
        if let Some(maintenance) = maintenance {
            let mut stopped = maintenance.writer_stopped_signal();
            maintenance.close();
            if self
                .clock
                .timeout(frame_timeout, stopped.wait_for(|stopped| *stopped))
                .await
                .is_err()
            {
                all_stopped = false;
            } else {
                self.state
                    .lock()
                    .expect("computer links lock")
                    .stopping_maintenance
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
        link.set_office_python(None);
        self.notify_channel_change(computer);
        let mut stopped = link.writer_stopped_signal();
        link.close();
        if self
            .clock
            .timeout(frame_timeout, stopped.wait_for(|stopped| *stopped))
            .await
            .is_err()
        {
            // The writer may be wedged on a partial frame. Abort it; the
            // connection handler owns its join and marks completion only after
            // the writer is gone, so wait for that same completion.
            link.abort_writer();
            if self
                .clock
                .timeout(frame_timeout, stopped.wait_for(|stopped| *stopped))
                .await
                .is_err()
            {
                return false;
            }
        }
        self.state
            .lock()
            .expect("computer links lock")
            .stopping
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
