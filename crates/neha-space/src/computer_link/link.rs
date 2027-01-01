//! One Computer's live control channel ([`ComputerLink`]) and its RPC,
//! screen/permission, workspace, and lifecycle operations.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::clock::{Clock, ClockExt as _};
use neha::computer::{ChannelCapabilities, ResolvedAppTarget, ScreenCommand};
use neha::id::Id;
use neha::record::ScreenGeometry;
use neha_computer::channel::{ComputerMcpServerConfig, HostFrame, PlatformOs};
use neha_computer::{Action, ComputerUpdateCapability};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};

use super::app_handles::AppHandleCache;
use super::mcp::LinkMcpState;
use super::updates::HelloMetadata;
use super::{Answer, OFFLINE, RequestAttempt, ScreenDeclaration, valid_office_python};

/// Resolves one waiting request.
type Pending = oneshot::Sender<Answer>;

/// Cohesive channel runtime state for one [`ComputerLink`].
///
/// Consolidates workspace, office Python, screen capabilities, live app
/// handles, pending RPCs, and the writer abort handle behind a single leaf
/// mutex that is never held across `.await` and never nested with
/// [`LinkMcpState`].
pub(super) struct LinkState {
    /// The working directory the Computer reported in its latest greeting.
    reported_workspace: Option<String>,
    /// The managed office Python interpreter the latest greeting reported.
    office_python: Option<String>,
    /// Screen observations belonging to this connection.
    pub(super) screen: ScreenDeclaration,
    /// Live application handle metadata reported by this connection, per Bot.
    app_metadata: AppHandleCache,
    /// The requests whose answers are still owed, by Space-assigned id.
    pending: HashMap<u64, Pending>,
    /// The writer's abort handle; the socket handler owns its join.
    writer_abort: Option<tokio::task::AbortHandle>,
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
    /// Cohesive runtime state for this channel (workspace, screen, handles,
    /// pending requests, writer abort).
    pub(super) state: Mutex<LinkState>,
    /// Cohesive MCP server inventory, tool cache, failure cooldowns, and
    /// active list flights for this channel.
    pub(super) mcp: Mutex<LinkMcpState>,
    pub(super) local_viewers: AtomicU32,
    /// The writer half of the Computer's WebSocket.
    frames: mpsc::Sender<HostFrame>,
    /// Set once the channel is closing; no new request may then enter.
    closed: AtomicBool,
    /// Tells the connection handler that the channel is going away.
    closer: watch::Sender<bool>,
    /// Set once the writer has stopped dispatching frames.
    pub(super) writer_stopped: watch::Sender<bool>,
    /// The Space-wide request id source for background MCP list requests.
    pub(super) next_id: Arc<AtomicU64>,
    /// Shared per-Space frame send timeout (in milliseconds).
    frame_timeout_ms: Arc<AtomicU64>,
    /// The clock used for MCP cooldowns and frame/discovery timeouts.
    pub(super) clock: Arc<dyn Clock>,
    /// The version metadata this Computer's Hello declared.
    pub(super) metadata: HelloMetadata,
    /// Recognized optional capabilities negotiated for this channel.
    capabilities: ChannelCapabilities,
    /// Signals the socket read loop to send an immediate heartbeat probe after
    /// an in-flight request timed out, so half-open connections close promptly.
    liveness_probe: tokio::sync::Notify,
}

impl ComputerLink {
    /// Builds a link over a frame writer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        computer: Id,
        version: u32,
        path_style: neha::folder::PathStyle,
        connection: Option<String>,
        frames: mpsc::Sender<HostFrame>,
        mut screen: ScreenDeclaration,
        next_id: Arc<AtomicU64>,
        frame_timeout_ms: Arc<AtomicU64>,
        clock: Arc<dyn Clock>,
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
            state: Mutex::new(LinkState {
                reported_workspace: None,
                office_python: None,
                screen,
                app_metadata: AppHandleCache::default(),
                pending: HashMap::new(),
                writer_abort: None,
            }),
            mcp: Mutex::new(LinkMcpState::default()),
            local_viewers: AtomicU32::new(0),
            frames,
            closed: AtomicBool::new(false),
            closer,
            writer_stopped,
            next_id,
            frame_timeout_ms,
            clock,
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

    /// Records the working directory the Computer reported in its greeting.
    ///
    /// An empty path names no directory: a Computer that has not opened its
    /// Workspace yet reports none, and the Space keeps showing the record.
    pub fn set_reported_workspace(&self, workspace: Option<String>) {
        self.state
            .lock()
            .expect("computer link lock")
            .reported_workspace = workspace.filter(|directory| !directory.trim().is_empty());
    }

    /// The working directory this channel's Computer last reported.
    #[must_use]
    pub fn reported_workspace(&self) -> Option<String> {
        self.state
            .lock()
            .expect("computer link lock")
            .reported_workspace
            .clone()
    }

    /// Records the managed office Python interpreter one greeting reported.
    ///
    /// A path outside the Host's bounds is dropped, and `None` clears any
    /// value an earlier greeting on this channel recorded.
    pub fn set_office_python(&self, path: Option<String>) {
        self.state.lock().expect("computer link lock").office_python =
            path.filter(|path| valid_office_python(path));
    }

    /// The managed office Python interpreter this channel's Computer reported.
    #[must_use]
    pub fn office_python(&self) -> Option<String> {
        self.state
            .lock()
            .expect("computer link lock")
            .office_python
            .as_deref()
            .filter(|path| valid_office_python(path))
            .map(ToOwned::to_owned)
    }

    pub(crate) fn declared_screen(&self) -> Option<bool> {
        self.state
            .lock()
            .expect("computer link lock")
            .screen
            .available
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
        let state = self.state.lock().expect("computer link lock");
        state.screen.available == Some(true) && state.screen.local_viewing
    }

    pub(crate) fn supports_local_control(&self) -> bool {
        let state = self.state.lock().expect("computer link lock");
        state.screen.available == Some(true)
            && state.screen.local_viewing
            && state.screen.local_control
    }

    /// Returns whether the daemon accepts a text input event.
    pub fn supports_text_input(&self) -> bool {
        self.state
            .lock()
            .expect("computer link lock")
            .screen
            .supports_text_input
    }

    /// Returns whether the daemon accepts the horizontal axis of a wheel event.
    pub fn supports_horizontal_wheel(&self) -> bool {
        self.state
            .lock()
            .expect("computer link lock")
            .screen
            .supports_horizontal_wheel
    }

    /// Returns whether the daemon accepts a target-based app scroll.
    pub fn supports_app_scroll_target(&self) -> bool {
        self.state
            .lock()
            .expect("computer link lock")
            .screen
            .supports_app_scroll_target
    }

    /// Returns the operating system the daemon declared, when it named one.
    pub fn platform_os(&self) -> Option<PlatformOs> {
        self.state.lock().expect("computer link lock").screen.os
    }

    /// Returns whether the daemon reported an application-control driver.
    #[must_use]
    pub fn has_app_driver(&self) -> bool {
        self.state
            .lock()
            .expect("computer link lock")
            .screen
            .has_app_driver
    }

    /// Returns a cloned snapshot of this link's screen declaration.
    pub(super) fn screen_snapshot(&self) -> ScreenDeclaration {
        self.state
            .lock()
            .expect("computer link lock")
            .screen
            .clone()
    }

    /// Returns whether one operating-system permission is granted on this link.
    pub(super) fn permission_granted(&self, kind: &str) -> Option<bool> {
        let state = self.state.lock().ok()?;
        Some(state.screen.permission_granted(kind))
    }

    /// Evaluates this link's application-control readiness.
    pub(super) fn app_control_readiness(&self) -> Result<(), &'static str> {
        let Ok(state) = self.state.lock() else {
            return Err("unsupported");
        };
        if !state.screen.has_app_driver {
            return Err("unsupported");
        }
        if state.screen.permission_granted("accessibility") {
            Ok(())
        } else if state.screen.os == Some(PlatformOs::Windows)
            || (state.screen.os.is_none() && self.path_style == neha::folder::PathStyle::Windows)
        {
            Err("desktop_locked")
        } else {
            Err("permission_required")
        }
    }

    /// Records one successful `app_windows` result for `bot`.
    ///
    /// A malformed or truncated result updates nothing: an entry is only
    /// stored from a complete JSON array of window records.
    pub fn record_app_windows(&self, bot: Id, output: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.app_metadata.record_app_windows(bot, output);
        }
    }

    /// Records one successful `app_observe` result for `bot`.
    ///
    /// The first line names the application, window, and observation. A
    /// parenthesized application name fills in an identity the window list
    /// did not report, keeping any bundle id it did; a known window keeps its
    /// title.
    pub fn record_app_observe(&self, bot: Id, output: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.app_metadata.record_app_observe(bot, output);
        }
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
        let state = self.state.lock().ok()?;
        state.app_metadata.resolve_app_target(bot, arguments)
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
        let state = self.state.lock().ok()?;
        state.app_metadata.resolve_observation_scope(bot, target)
    }

    pub(super) fn update_permissions(
        &self,
        permissions: Vec<neha_computer::channel::PlatformPermission>,
    ) -> bool {
        let mut state = self.state.lock().expect("computer link lock");
        let screen = &mut state.screen;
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
        !self.closed.load(Ordering::SeqCst) && self.frames.try_send(frame).is_ok()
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

    /// Asks this Computer to change its background-process limit and waits for
    /// the machine's acknowledgement.
    ///
    /// The Computer answers only after validating, persisting, and applying
    /// the new limit without stopping running processes, so the caller may
    /// treat the answer's limit as the value now in effect.
    pub async fn set_max_background_processes(&self, id: u64, limit: usize) -> Answer {
        self.request(id, HostFrame::SetMaxBackgroundProcesses { id, limit })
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
    #[allow(clippy::too_many_arguments)]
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
                        .state
                        .lock()
                        .expect("computer link lock")
                        .pending
                        .remove(&self.id);
                }
            }
        }

        let (sender, receiver) = oneshot::channel();
        {
            let mut state = self.state.lock().expect("computer link lock");
            if self.is_closed() {
                return RequestAttempt::NotSentClosed;
            }
            if state.pending.insert(id, sender).is_some() {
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
        let room = self
            .clock
            .timeout(self.frame_timeout(), self.frames.clone().reserve_owned())
            .await;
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
            .state
            .lock()
            .expect("computer link lock")
            .pending
            .remove(&id)
            .is_some();
        if removed {
            self.notify_reliably(HostFrame::Cancel { id });
        }
    }

    /// Resolves the request an answer names; an unknown id is ignored.
    pub fn deliver(&self, id: u64, answer: Answer) {
        let sender = self
            .state
            .lock()
            .expect("computer link lock")
            .pending
            .remove(&id);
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
        self.state
            .lock()
            .map(|state| state.pending.len())
            .unwrap_or(0)
    }

    /// Fails every pending request and refuses new ones.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let pending: Vec<Pending> = {
            let mut state = self.state.lock().expect("computer link lock");
            // A closed connection's handles can never resolve again.
            state.app_metadata.clear();
            state.pending.drain().map(|(_, sender)| sender).collect()
        };
        // `send_replace` also works when no handler subscribed yet: it stores
        // the value, so a later subscriber still sees the closed channel.
        let _ = self.closer.send_replace(true);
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
        self.state.lock().expect("computer link lock").writer_abort = Some(abort);
    }

    /// Forces a stalled writer to stop; the handler still awaits its join.
    pub fn abort_writer(&self) {
        let abort = self
            .state
            .lock()
            .expect("computer link lock")
            .writer_abort
            .take();
        if let Some(abort) = abort {
            abort.abort();
        }
    }
}
