//! The Computer channel: connection, frame dispatch, and action ownership.
//!
//! The reader handles screen and control frames outside the action queue; the
//! worker owns each running child and cancels it when the channel ends. Screen
//! and desktop lifecycle belongs to the sibling [`super::screen`] module.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use crate::resident::{Runtimes, bot_runtime, deliver_file, open_delivery, read_for_run};
use crate::screen_backend::LocalApps;
use crate::{
    ActionStatus, CHANNEL_VERSION, ChannelCapabilities, ComputerRuntime as _, DesktopSettings,
    Desktops, DeviceFrame, HostFrame, LocalRuntime, MAX_CHANNEL_FRAME_BYTES,
    MIN_SPACE_CHANNEL_VERSION, REMOTE_UPDATE_CAPABILITY, ToolOutput,
};
use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use neha::computer::{
    DesktopPowerState, MAX_BACKGROUND_PROCESSES_CAPABILITY, MAX_MAX_BACKGROUND_PROCESSES,
    MIN_MAX_BACKGROUND_PROCESSES,
};
use neha::folder::{PathStyle, normalize_recorded_workspace_for, normalize_workspace_for};
use neha::record::ScreenGeometry;
use neha_computer::channel::{PlatformOs, PlatformPermission};
use neha_computer::local::mcp::McpHost;
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::SPACE_UNREACHABLE;
use super::endpoints;

use super::config::{normalized_any_space_url, normalized_worker_url};
use super::desktop_events::{
    ActionPhase, DesktopControlEvent, DesktopInboundEvent, DesktopPowerCell,
    emit as emit_desktop_event,
};
use super::screen::{
    Activities, ControlState, Controls, Draining, Injector, MachineControls, ScreenInput, Screens,
    apply_control_mode, close_screen, hosted_input, local_input, open_screen, shutdown_screens,
    submit_control_event, viewer_departed, wire_picture,
};
use super::update_engine::{confirm, rollback_and_restart};
use super::update_pending::{
    HANDSHAKE_WINDOW, PendingUpdate, Startup, classify_for_executable, now_ms,
};
use super::update_task::{self, Outbound, UpdateChannel, UpdateCommitGate, UpdateSlot};
use super::{Config, WorkspaceStore};

pub(super) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Explicit timeouts for one Computer channel connection and its frame loops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelTimings {
    /// How long opening one channel may take: DNS, TCP, TLS, and the WebSocket
    /// upgrade all count against it.
    pub connect_timeout: Duration,
    /// How long the reader may wait for a frame before treating the link as
    /// half-open. The Space pings every 15 seconds, so three missed pings mean
    /// the Space is unreachable or the link is blackholed.
    pub silent_read_timeout: Duration,
    /// How long one socket write or flush may take before the channel is
    /// dropped.
    pub write_timeout: Duration,
}

impl Default for ChannelTimings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            silent_read_timeout: Duration::from_secs(45),
            write_timeout: Duration::from_secs(10),
        }
    }
}

/// Connects a WebSocket request, pinning `*.localhost` targets directly to loopback.
///
/// Preserves the request URI and `Host` header (and TLS SNI for `wss://`) without
/// querying OS DNS for `*.localhost` subdomains, which fail to resolve on some
/// Windows and container configurations.
pub async fn connect_websocket(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
    config: Option<WebSocketConfig>,
    disable_nagle: bool,
) -> std::result::Result<
    (
        WebSocketStream<MaybeTlsStream<TcpStream>>,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    connect_websocket_with_timeout(
        request,
        config,
        disable_nagle,
        ChannelTimings::default().connect_timeout,
    )
    .await
}

/// Connects a WebSocket request with an explicit upgrade timeout.
pub(crate) async fn connect_websocket_with_timeout(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
    config: Option<WebSocketConfig>,
    disable_nagle: bool,
    connect_timeout: Duration,
) -> std::result::Result<
    (
        WebSocketStream<MaybeTlsStream<TcpStream>>,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    match tokio::time::timeout(
        connect_timeout,
        dial_websocket(request, config, disable_nagle),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(tokio_tungstenite::tungstenite::Error::Io(
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the Space did not answer the WebSocket upgrade in time",
            ),
        )),
    }
}

/// Opens one WebSocket and turns on TCP keepalive under it.
async fn dial_websocket(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
    config: Option<WebSocketConfig>,
    disable_nagle: bool,
) -> std::result::Result<
    (
        WebSocketStream<MaybeTlsStream<TcpStream>>,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    let scheme = request.uri().scheme_str().map(str::to_ascii_lowercase);
    if matches!(scheme.as_deref(), Some("ws" | "wss"))
        && let Some((_, port)) =
            super::config::localhost_subdomain_target(&request.uri().to_string())
    {
        let addrs = [
            std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port)),
            std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)),
        ];
        let tcp = TcpStream::connect(&addrs[..]).await?;
        if disable_nagle {
            let _ = tcp.set_nodelay(true);
        }
        let (socket, response) = match scheme.as_deref() {
            Some("ws") => {
                tokio_tungstenite::client_async_with_config(
                    request,
                    MaybeTlsStream::Plain(tcp),
                    config,
                )
                .await?
            }
            Some("wss") => {
                tokio_tungstenite::client_async_tls_with_config(request, tcp, config, None).await?
            }
            _ => unreachable!("checked above"),
        };
        enable_tcp_keepalive(&socket);
        return Ok((socket, response));
    }
    let (socket, response) =
        tokio_tungstenite::connect_async_with_config(request, config, disable_nagle).await?;
    enable_tcp_keepalive(&socket);
    Ok((socket, response))
}

/// Turns on TCP keepalive under a channel's WebSocket.
///
/// The Space's pings and the reader's silent-read deadline detect a half-open
/// link at the application layer; keepalive makes the OS probe an idle link
/// too. A socket that refuses the option still serves the channel, so a
/// platform failure is only reported.
fn enable_tcp_keepalive(socket: &Socket) {
    let tcp = socket.get_ref().get_ref();
    if let Err(error) = socket2::SockRef::from(tcp).set_keepalive(true) {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.channel.keepalive_failed",
            %error,
            "could not enable TCP keepalive on the Space channel"
        );
    }
}

/// What one channel's frames run against.
#[derive(Clone, Copy)]
pub(super) struct FrameContext<'a> {
    /// The daemon's own settings.
    pub(super) config: &'a Config,
    /// Directories the fence hides from a Bot.
    pub(super) hidden: &'a [PathBuf],
    /// Directories the fence refuses to write.
    pub(super) denied: &'a [PathBuf],
    /// The runtimes kept across frames, by Bot.
    pub(super) runtimes: &'a Runtimes,
    /// The Workspace this Computer currently serves; a working-directory
    /// change replaces its value so every later frame uses the new directory.
    pub(super) active_workspace: &'a Arc<RwLock<PathBuf>>,
    /// Workspace roots this Computer previously served, which pinned Runs may
    /// still name.
    pub(super) workspace_history: &'a Arc<Mutex<HashSet<PathBuf>>>,
    /// The action this channel is running now, so it can be stopped.
    pub(super) current: &'a Mutex<Option<Arc<LocalRuntime>>>,
    /// The desktops this channel started.
    pub(super) desktops: &'a Arc<Desktops>,
    pub(super) local_apps: &'a LocalApps,
    /// The screens viewers are watching, which keep a desktop busy.
    pub(super) screens: &'a Screens,
    /// The screens a User holds, whose input is injected and whose Bot's
    /// screen actions are refused.
    pub(super) controls: &'a Controls,
    /// When each Bot's desktop last worked, so an idle one stops.
    pub(super) activities: &'a Activities,
    /// Serializes one channel's desktop capacity check with its desktop start,
    /// so two simultaneous starts cannot both pass the bound.
    pub(super) desktop_starts: &'a Arc<tokio::sync::Mutex<()>>,
    /// Tells a desktop's idle check to end with the channel.
    pub(super) stop: Option<&'a watch::Receiver<bool>>,
    /// The screen tasks the channel still has to join.
    pub(super) draining: &'a Draining,
    /// Whether this channel serves a worker.
    pub(super) worker: bool,
}

/// How long a daemon waits for the Space to acknowledge its greeting.
const HELLO_ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// How the Space accepted this daemon's greeting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WelcomeMode {
    /// A working channel.
    Full,
    /// The permanent `update_only` maintenance channel.
    UpdateOnly,
}

/// One accepted greeting's mode and the Space build metadata it carried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Welcome {
    /// The channel part the Space accepted.
    pub mode: WelcomeMode,
    /// The Space's application version, when the greeting carried one.
    pub space_version: Option<String>,
    /// The Space's build identifier, when the greeting carried one.
    pub space_build_id: Option<String>,
    /// The newest channel version the Space speaks, when the greeting carried one.
    pub space_channel_version: Option<u32>,
    /// The channel version negotiated for this connection.
    pub negotiated_channel_version: u32,
    /// Recognized optional capabilities this Space understands.
    pub space_capabilities: ChannelCapabilities,
}

/// A Space refused this Computer's channel version.
#[derive(Debug)]
pub struct VersionRejected {
    /// The structured reason: `version_mismatch` or `space_outdated`.
    pub reason: &'static str,
    /// The readable detail for diagnostics.
    pub detail: String,
    /// The Space's application version, when `HelloRejected` carried one.
    pub space_version: Option<String>,
    /// The Space's newest channel version, when `HelloRejected` carried one.
    pub space_channel_version: Option<u32>,
    /// The Space's oldest working channel version, when `HelloRejected` carried one.
    pub min_channel_version: Option<u32>,
}

impl std::fmt::Display for VersionRejected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for VersionRejected {}

/// A maintenance channel ended while this Computer still needs an update.
#[derive(Debug)]
pub struct UpdateRequired {
    /// The readable detail for diagnostics.
    pub detail: String,
}

impl std::fmt::Display for UpdateRequired {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for UpdateRequired {}

/// Returns the structured reason when `error` is a version refusal.
pub(crate) fn version_rejection_reason(error: &anyhow::Error) -> Option<&'static str> {
    error
        .downcast_ref::<VersionRejected>()
        .map(|rejected| rejected.reason)
}

/// Whether `error` says an `update_only` maintenance channel ended.
pub(crate) fn maintenance_ended(error: &anyhow::Error) -> bool {
    error.downcast_ref::<UpdateRequired>().is_some()
}

/// Returns the version-refusal reason a greeting close frame names.
///
/// The Space closes an old Computer with a policy frame whose reason explains
/// the version mismatch. Any other close (a Space stop, a dropped socket) is
/// an ordinary channel loss and leaves the normal retry schedule in place.
fn close_version_rejection(
    frame: &tokio_tungstenite::tungstenite::protocol::CloseFrame,
) -> Option<&'static str> {
    let lower = frame.reason.as_str().to_ascii_lowercase();
    let names_space_outdated = lower.contains("space outdated")
        || lower.contains("newer space")
        || lower.contains("space is too old")
        || lower.contains("update this space")
        || lower.contains("requires a newer space");
    let names_version = lower.contains("channel version")
        || lower.contains("version")
        || lower.contains("too old")
        || lower.contains("too new")
        || lower.contains("neha is too old");
    if names_space_outdated {
        Some("space_outdated")
    } else if names_version {
        Some("version_mismatch")
    } else {
        None
    }
}

/// Filters this Computer's advertised capabilities to those supported by
/// `version`, keeping a legacy `HelloRejected(SpaceOutdated)` one-shot
/// fallback self-consistent during mixed-pod rollouts.
fn capabilities_for_version(version: u32) -> Vec<String> {
    if version >= CHANNEL_VERSION {
        return ChannelCapabilities::advertised();
    }
    let allowed = ChannelCapabilities::from_negotiated(version, &[]);
    ChannelCapabilities::advertised()
        .into_iter()
        .filter(|name| allowed.supports(name))
        .collect()
}

/// Returns the capability names one greeting declares.
///
/// Channel features follow the negotiated version. A Hosted Worker also
/// reports the user-space tools its image provides; a Desktop-managed Local
/// Computer reports its reported-fact Desktop install capability, while a CLI
/// Local Computer declares none of them and keeps its existing wire shape.
fn hello_capabilities(
    version: u32,
    worker: bool,
    worker_tools: &[&'static str],
    desktop_managed: bool,
) -> Vec<String> {
    let mut capabilities = capabilities_for_version(version);
    if worker {
        // A Hosted Worker's limit is pinned by its container environment and
        // cannot be changed through the channel, so it does not advertise the
        // editable capability even though its greeting reports the limit.
        capabilities.retain(|name| name != MAX_BACKGROUND_PROCESSES_CAPABILITY);
        capabilities.extend(worker_tools.iter().map(|tool| (*tool).to_owned()));
    }
    if !worker && desktop_managed {
        capabilities.push(crate::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned());
    }
    capabilities
}

/// The automatic-install fact a greeting declares.
///
/// Only a Desktop-managed Local Computer reports it, from the launch
/// environment its shell set; a CLI Local Computer and a Hosted Worker omit it.
fn desktop_auto_install_fact(
    worker: bool,
    desktop_managed: bool,
    configured: Option<&str>,
) -> Option<bool> {
    (!worker && desktop_managed).then(|| configured == Some("1"))
}

/// The device-local desktop power tiers a greeting declares.
///
/// Only a Desktop-managed Local Computer reports them, from the launch
/// environment its shell set; a CLI Local Computer and a Hosted Worker omit
/// them. The shell refreshes them over the stdin control pipe when a switch or
/// power source changes.
fn desktop_power_fact(
    worker: bool,
    desktop_managed: bool,
    power: &DesktopPowerCell,
) -> Option<DesktopPowerState> {
    (!worker && desktop_managed).then(|| power.get().unwrap_or_default())
}

/// The launch-time desktop power facts read from this daemon's environment.
/// Queries the current platform permissions while one work guard is held.
///
/// Both the HostFrame::QueryPermissions branch and the desktop session event
/// branch start the same future, so the reader keeps one probe type.
async fn permission_probe(
    work: super::work::WorkGuard,
    apps: Arc<LocalApps>,
) -> Vec<PlatformPermission> {
    let _work = work;
    apps.permissions().await
}

/// Turns one session event into the frame the Space reads.
fn event_frame(event: neha_computer::local::SessionEvent) -> DeviceFrame {
    match event {
        neha_computer::local::SessionEvent::Ended(ended) => DeviceFrame::ProcessEnded {
            bot: ended.bot,
            run: ended.run,
            session: ended.session,
            owner_key: ended.owner_key,
            exit_code: ended.exit_code,
            signal: ended.signal,
            stop_reason: ended.stop_reason,
            snapshot: ended.snapshot,
        },
        neha_computer::local::SessionEvent::WatchFired(fired) => DeviceFrame::ProcessWatchFired {
            bot: fired.bot,
            owner_key: fired.owner_key,
            session: fired.session,
            watch_id: fired.watch_id,
            reason: fired.reason,
            snapshot: fired.snapshot,
        },
    }
}

/// Starts the task that turns the manager's session events into frames.
///
/// A natural exit or a fired watch has no request to answer, so it cannot
/// travel as a result. The task forwards each event through the same answer
/// queue, which keeps the channel's byte budget and its back-pressure. It
/// ends when the manager detaches: the sender is dropped, so every event that
/// was already delivered is drained before the task returns.
///
/// A queue that refuses a frame does not lose the events: the failing event and
/// everything the manager already handed over go back to the offline queue, so
/// the next connection replays them. A wake is the only reason a background
/// process is worth keeping, and the Space that was connected to a dying socket
/// never saw it.
fn spawn_event_forwarder(
    events: mpsc::UnboundedReceiver<neha_computer::local::SessionEvent>,
    processes: Arc<crate::ProcessManager>,
    answers: mpsc::Sender<(String, usize)>,
    outbound: Arc<AtomicUsize>,
    stop: watch::Sender<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut events = events;
        let mut pending = Vec::new();
        let mut stopped = stop.subscribe();
        loop {
            // `changed()` only reports a later change; a teardown that set the
            // flag before this task's first poll must be seen here. Close the
            // receiver first so no event can land after the final drain.
            if *stopped.borrow() {
                events.close();
                while let Ok(event) = events.try_recv() {
                    pending.push(event);
                }
                break;
            }
            let Some(event) = events.recv().await else {
                break;
            };
            let frame = event_frame(event.clone());
            // A channel that is ending while this event waits for room in the
            // answer queue must not take the event with it: the teardown stops
            // the forwarding task after a grace, so an event still held here
            // would be lost.
            let queued = tokio::select! {
                biased;
                _ = stopped.changed() => None,
                queued = queue_frame(&answers, &outbound, &frame) => Some(queued),
            };
            match queued {
                Some(Ok(())) => {}
                // A notice the byte budget cannot take must not be dropped
                // silently: the current event and everything queued behind it
                // go back to the manager, whose offline queue the next
                // connection drains.
                Some(Err(QueueError::TooLarge | QueueError::Broken)) | None => {
                    pending.push(event);
                    // Close before draining: a publish racing this teardown
                    // would otherwise land between the final try_recv and the
                    // drop below and be lost.
                    events.close();
                    while let Ok(event) = events.try_recv() {
                        pending.push(event);
                    }
                    break;
                }
            }
        }
        // The receiver must be gone before the events go back: the hub still
        // holds this channel's sender, and a send would otherwise land in the
        // queue this task just stopped reading.
        drop(events);
        if !pending.is_empty() {
            processes.requeue_events(pending);
            stop.send_replace(true);
        }
    })
}

/// A reader, writer, or action task panicked. The payload is deliberately not
/// carried: Supervisor gets a nonzero exit and diagnostics gets the location.
#[derive(Debug)]
pub(super) struct ChannelPanic;

impl std::fmt::Display for ChannelPanic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the Computer channel task panicked")
    }
}

impl std::error::Error for ChannelPanic {}

/// The daemon asked this channel to stop and its writer noticed first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChannelStopped;

impl std::fmt::Display for ChannelStopped {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the channel writer stopped")
    }
}

impl std::error::Error for ChannelStopped {}

/// One or more managed session trees did not confirm their exit.
///
/// This is not a lost connection: the channel stopped, and a process this
/// Computer started may still run. A caller must not reconnect and forget it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UnconfirmedTrees(pub(super) usize);

impl std::fmt::Display for UnconfirmedTrees {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} managed session trees did not confirm their exit",
            self.0
        )
    }
}

impl std::error::Error for UnconfirmedTrees {}

/// How many cancelled request ids one channel remembers at once.
///
/// Late cancels for requests that already finished stay bounded so a long-lived
/// channel cannot grow memory without limit.
const MAX_CANCELLED_IDS: usize = CHANNEL_QUEUE * 2;

/// Coordinates out-of-band `HostFrame::Cancel` notices from the reader task to
/// the serial action worker task without blocking either side.
#[derive(Default)]
pub(super) struct CancelTracker {
    ids: Mutex<VecDeque<u64>>,
    notify: Notify,
}

impl CancelTracker {
    pub(super) fn cancel(&self, id: u64) {
        let mut ids = self.ids.lock().expect("cancel tracker lock");
        if !ids.contains(&id) {
            if ids.len() >= MAX_CANCELLED_IDS {
                ids.pop_front();
            }
            ids.push_back(id);
        }
        drop(ids);
        self.notify.notify_waiters();
    }

    /// Whether one request was cancelled and not yet consumed.
    pub(super) fn is_cancelled(&self, id: Option<u64>) -> bool {
        let Some(id) = id else {
            return false;
        };
        self.ids
            .lock()
            .expect("cancel tracker lock")
            .iter()
            .any(|queued| *queued == id)
    }

    pub(super) fn take(&self, id: u64) -> bool {
        let mut ids = self.ids.lock().expect("cancel tracker lock");
        let Some(index) = ids.iter().position(|queued| *queued == id) else {
            return false;
        };
        ids.remove(index);
        true
    }

    pub(super) async fn wait_for(&self, id: Option<u64>) {
        let Some(id) = id else {
            return std::future::pending().await;
        };
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register before inspecting the queue so a concurrent `cancel`
            // between `take` and `notified.await` cannot be missed.
            notified.as_mut().enable();
            if self.take(id) {
                return;
            }
            notified.await;
        }
    }
}

/// How long a cancelled action may take to end before its task is dropped.
pub(super) const CANCEL_GRACE: Duration = Duration::from_secs(2);
/// How many frames may wait in one direction of one channel.
const CHANNEL_QUEUE: usize = 64;
/// How many unprocessed bytes may wait toward the worker (inbound).
///
/// Two cross-Computer transfer limits in production. A test build uses a
/// smaller sum so the budget path is exercised cheaply.
const INBOUND_QUEUE_BYTES: usize = if cfg!(any(test, feature = "test-support")) {
    1 << 20
} else {
    2 * (neha::file::MAX_TRANSFER_BYTES as usize)
};
/// How many unprocessed bytes may wait toward the socket (outbound).
///
/// Two cross-Computer transfer limits in production. A test build keeps a cap
/// above the socket buffers a test can fill, so the write-deadline path stays
/// reachable.
pub(super) const OUTBOUND_QUEUE_BYTES: usize = if cfg!(any(test, feature = "test-support")) {
    32 << 20
} else {
    2 * (neha::file::MAX_TRANSFER_BYTES as usize)
};

/// Returns whether the Space refused the Computer's credential with a 401.
///
/// The WebSocket upgrade carries the Computer token, so the refusal arrives as
/// an HTTP status. A 401 is a dead credential: pairing again is required, so
/// the daemon ends that Space at once. A 403 is not a credential refusal: a
/// proxy or Host policy can produce it, so [`refused_by_proxy`] classifies it
/// and the daemon retries it for a bounded window before blaming the proxy.
pub fn refused_credential(error: &anyhow::Error) -> bool {
    http_status(error) == Some(tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED)
}

/// Returns whether a proxy refused the upgrade before it reached the Space.
///
/// A 403 is a policy answer: the Host may disagree with the public origin, or
/// a proxy may deny the path. It is still fatal, because retrying a policy
/// refusal indefinitely hides the misconfiguration, so the daemon retries it
/// for a bounded window before ending; its diagnostic names the Host/proxy
/// check rather than a dead credential.
pub fn refused_by_proxy(error: &anyhow::Error) -> bool {
    http_status(error) == Some(tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN)
}

/// Returns whether a channel failed because managed session trees did not
/// confirm their exit.
///
/// This is not a lost connection: a process this Computer started may still be
/// running, so every caller must stop the Space instead of reconnecting or
/// restarting it.
pub fn unconfirmed_trees(error: &anyhow::Error) -> bool {
    error.downcast_ref::<UnconfirmedTrees>().is_some()
}

/// Returns the HTTP status a WebSocket upgrade answered with, if any.
pub fn http_status(
    error: &anyhow::Error,
) -> Option<tokio_tungstenite::tungstenite::http::StatusCode> {
    error.chain().find_map(|cause| {
        match cause.downcast_ref::<tokio_tungstenite::tungstenite::Error>() {
            Some(tokio_tungstenite::tungstenite::Error::Http(response)) => Some(response.status()),
            _ => None,
        }
    })
}

/// Mints the random generation one connection's sessions are scoped by.
///
/// A 128-bit random value cannot repeat between two connections of one
/// Computer, so a replacement can never inherit the old connection's session
/// ids, and a session id names its connection as well as its Computer.
fn connection_token() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// One update record a daemon owes the Space a report for.
#[derive(Clone, Debug)]
struct Due {
    pending: PendingUpdate,
    /// Why the handshake failed and the previous executable could not be
    /// restored, when that is what happened.
    failure: Option<String>,
    /// Set once `Welcome` arrives on a channel: the new executable is healthy
    /// and `expire()` must never roll it back, even while reporting progress
    /// or after a write failure.
    welcomed: bool,
    /// Set when rollback failed because the backup executable no longer exists
    /// on disk (`NotFound`). Once `Failed` is reported, the unrecoverable
    /// pending record is cleared so future updates are not permanently blocked.
    unrecoverable: bool,
}

/// What one daemon does about a pending self-update record.
///
/// The executable that stages an update leaves `update-pending.json` in the
/// Computer home. The daemon serving the Space that asked for it settles the
/// record with its first acknowledged greeting: the new executable reports
/// `Succeeded` and clears the record and the backup; the restored previous one
/// reports `RolledBack`. A new executable that cannot get its greeting
/// acknowledged inside [`HANDSHAKE_WINDOW`] — it crashed, was stopped, or
/// cannot reach the Space — is replaced by the previous one again, so a
/// release that cannot run never leaves a machine offline. The greeting is
/// acknowledged before anything is reported, so the report always travels on
/// the connection the Space already trusts.
#[derive(Debug, Default)]
pub(super) struct UpdateHandshake {
    pending: Mutex<Option<Due>>,
    computer_home: PathBuf,
}

impl UpdateHandshake {
    /// A handshake that owes nothing, for a Hosted Worker.
    pub(super) fn none() -> Self {
        Self::default()
    }

    /// Reads the record for the Space `space_key` pairs with and acts on it.
    ///
    /// A new executable whose window already ran out is replaced by the
    /// previous one before this returns; a failed rollback becomes the
    /// failure the next greeting reports.
    pub(super) fn load(
        computer_home: PathBuf,
        space_key: &str,
        current_exe: &Path,
    ) -> Result<Self> {
        let handshake = Self {
            pending: Mutex::new(None),
            computer_home: computer_home.clone(),
        };
        let Some(pending) = PendingUpdate::read(&computer_home)? else {
            return Ok(handshake);
        };
        // Another Space of this machine asked for the update; the daemon
        // serving that Space reports it.
        if pending.space_key != space_key {
            return Ok(handshake);
        }
        let due = match classify_for_executable(Some(pending), now_ms(), current_exe) {
            Startup::None => None,
            Startup::RolledBack(mut pending) => {
                // This also repairs a record whose restore succeeded but
                // whose rolled_back write failed. A repeated write failure
                // is harmless: the next start repeats the digest check.
                let _ = pending.mark_rolled_back(&computer_home);
                Some(Due {
                    pending,
                    failure: None,
                    welcomed: false,
                    unrecoverable: false,
                })
            }
            Startup::Awaiting(mut pending) => {
                pending.start_handshake(&computer_home, now_ms())?;
                Some(Due {
                    pending,
                    failure: None,
                    welcomed: false,
                    unrecoverable: false,
                })
            }
            Startup::Expired(mut pending) => {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.update.rollback",
                    space_key = %space_key,
                    request_id = %pending.request_id,
                    to_version = %pending.to_version,
                    reason = "handshake_expired",
                    "the new executable did not confirm its update in time; restoring the previous one"
                );
                let backup_missing = matches!(std::fs::exists(&pending.backup_path), Ok(false));
                match rollback_and_restart(&computer_home, &mut pending, current_exe) {
                    // Never returns: the previous executable replaces this one.
                    Ok(never) => match never {},
                    Err(error) => Some(Due {
                        pending,
                        failure: Some(format!(
                            "the new executable did not connect within the handshake window and the previous one could not be restored: {error}"
                        )),
                        welcomed: false,
                        unrecoverable: backup_missing,
                    }),
                }
            }
        };
        *handshake
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = due;
        Ok(handshake)
    }

    /// When the handshake window of the pending record ends, if one is running.
    pub(super) fn deadline(&self) -> Option<std::time::Instant> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending
            .as_ref()
            .filter(|due| due.failure.is_none() && !due.pending.rolled_back && !due.welcomed)
            .and_then(|due| due.pending.started_at)
            .map(|started| {
                let elapsed = Duration::from_millis(now_ms().saturating_sub(started));
                std::time::Instant::now() + HANDSHAKE_WINDOW.saturating_sub(elapsed)
            })
    }

    /// Ends the handshake window: a new executable that has not been
    /// acknowledged by now is replaced by the previous one.
    pub(super) fn expire(&self, current_exe: &Path) {
        let mut guard = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(due) = guard.as_mut() else {
            return;
        };
        if due.failure.is_some() || due.pending.rolled_back || due.welcomed {
            return;
        }
        tracing::warn!(
            target: "neha::computer",
            event = "computer.update.rollback",
            space_key = %due.pending.space_key,
            request_id = %due.pending.request_id,
            to_version = %due.pending.to_version,
            reason = "handshake_timeout",
            "the new executable did not connect within the handshake window; restoring the previous one"
        );
        let backup_missing = matches!(std::fs::exists(&due.pending.backup_path), Ok(false));
        match rollback_and_restart(&self.computer_home, &mut due.pending, current_exe) {
            // Never returns: the previous executable replaces this one.
            Ok(never) => match never {},
            Err(error) => {
                due.unrecoverable = backup_missing;
                due.failure = Some(format!(
                    "the new executable did not connect within the handshake window and the previous one could not be restored: {error}"
                ))
            }
        }
    }

    /// Reports the record's outcome on the channel that just acknowledged
    /// this daemon's greeting, then clears it.
    ///
    /// Disarms rollback under `self.pending` before awaiting the socket write:
    /// once `Welcome` has arrived, the new binary is healthy and `expire()`
    /// must never roll it back even if writing `UpdateProgress` times out or
    /// is interrupted by shutdown. Returns `Ok(false)` when `stopped` ended
    /// the write early.
    pub(super) async fn settle(
        &self,
        socket: &mut Socket,
        stopped: &mut watch::Receiver<bool>,
        report_progress: bool,
        write_timeout: Duration,
    ) -> Result<bool> {
        let due = {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(due) = guard.as_mut() else {
                return Ok(true);
            };
            // `Welcome` already arrived on this connection, so disarm the
            // rollback timer before any `.await`.
            due.welcomed = true;
            due.clone()
        };
        let (stage, message) = match &due.failure {
            Some(failure) => (neha::computer::UpdateStage::Failed, Some(failure.clone())),
            None => (due.pending.outcome(), None),
        };
        if report_progress {
            let frame = DeviceFrame::UpdateProgress {
                request_id: due.pending.request_id.clone(),
                stage,
                progress_pct: None,
                message: message.clone(),
            };
            let timed_send = async {
                tokio::time::timeout(write_timeout, send(socket, &frame, write_timeout))
                    .await
                    .context("the channel timed out while reporting the update outcome")?
            };
            if channel_step(stopped, timed_send).await?.is_none() {
                return Ok(false);
            }
        }
        tracing::info!(
            target: "neha::computer",
            event = "computer.update.finished",
            space_key = %due.pending.space_key,
            request_id = %due.pending.request_id,
            from_version = %due.pending.from_version,
            to_version = %due.pending.to_version,
            outcome = ?stage,
            reported = report_progress,
            error_message = message.as_deref().unwrap_or(""),
            "the update of this Computer is settled"
        );
        self.finish(due);
        Ok(true)
    }

    /// Keeps a recoverable failed rollback on disk so the next start retries.
    /// Clears the record and backup on success or rollback, and clears an
    /// unrecoverable missing-backup record after reporting `Failed` so future
    /// updates are not permanently blocked.
    fn finish(&self, due: Due) {
        if due.failure.is_some() {
            if due.unrecoverable {
                *self
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = None;
                super::update_pending::clear(&self.computer_home);
            }
            return;
        }
        *self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        confirm(&self.computer_home, &due.pending);
    }
}

/// Holds the channel to the Space until it closes, then returns the failure.
#[allow(clippy::too_many_arguments)]
pub(super) async fn connect_and_serve(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    worker: bool,
    runtimes: Runtimes,
    processes: Arc<crate::ProcessManager>,
    acknowledged: &AtomicBool,
    stop: watch::Sender<bool>,
    machine: Option<MachineControls>,
    active_workspace: Arc<RwLock<PathBuf>>,
    workspace_history: Arc<Mutex<HashSet<PathBuf>>>,
    workspace_store: Option<WorkspaceStore>,
    handshake: &UpdateHandshake,
    work: Arc<super::work::WorkTracker>,
    timings: ChannelTimings,
    computer_home: Option<&Path>,
    desktop_managed: bool,
    desktop_inbound: Option<tokio::sync::broadcast::Sender<DesktopInboundEvent>>,
    desktop_power: DesktopPowerCell,
) -> Result<()> {
    // A reconnect starts with fresh runtimes: descriptors opened for an older
    // channel must not outlive it or serve a different access choice.
    if let Ok(mut runtimes) = runtimes.lock() {
        runtimes.clear();
    }
    let socket_url = if worker {
        socket_url_worker(&config.space_url)?
    } else {
        socket_url(&config.space_url)?
    };
    let build_request = || -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
        let mut request = socket_url
            .as_str()
            .into_client_request()
            .context("the Space URL is not usable")?;
        // A worker reaches the Space on its private network but must present the
        // public browser authority the Space's Host guard expects.
        if worker
            && let Ok(host) = std::env::var("NEHA_WORKER_HOST")
            && !host.trim().is_empty()
        {
            let value = host
                .trim()
                .parse()
                .context("NEHA_WORKER_HOST is not a valid Host header")?;
            request
                .headers_mut()
                .insert(tokio_tungstenite::tungstenite::http::header::HOST, value);
        }
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", config.token)
                .parse()
                .context("the saved token is not usable")?,
        );
        // The bridge gate is a capability for the local bridge origin only; a
        // request to any other origin never carries it.
        if let Some(cookie) = config.bridge_cookie_for_url(&request.uri().to_string()) {
            request.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::header::COOKIE,
                cookie
                    .parse()
                    .context("the saved bridge cookie is not usable")?,
            );
        }
        Ok(request)
    };
    let initial_request = build_request()?;
    // A frame carries one File's bytes as base64, so both ends accept a frame
    // wider than the 16 MiB WebSocket default.
    let frame_limit = WebSocketConfig::default()
        .max_message_size(Some(MAX_CHANNEL_FRAME_BYTES))
        .max_frame_size(Some(MAX_CHANNEL_FRAME_BYTES));
    let mut stopped = stop.subscribe();
    if *stopped.borrow_and_update() {
        return Ok(());
    }
    // Finish discovery before the Space starts its greeting deadline.
    let local_apps = make_local_apps(worker, computer_home);
    let (apps, permissions, app_control_driver) = if worker {
        (false, vec![], crate::AppControlDriver::None)
    } else {
        local_apps.app_ready().await
    };
    let (supports_screen, local_control) = if worker {
        (true, false)
    } else {
        local_screen_available().await
    };
    let connecting = async move {
        connect_websocket_with_timeout(
            initial_request,
            Some(frame_limit),
            true,
            timings.connect_timeout,
        )
        .await
        .context(SPACE_UNREACHABLE)
    };
    let Some((mut socket, _)) = channel_step(&mut stopped, connecting).await? else {
        return Ok(());
    };

    let connection = connection_token();
    // A Computer's MCP servers are its owner's local configuration in
    // `<computer_home>/mcp.json`; the greeting reports only names and state.
    let mcp = Arc::new(match mcp_directory(config, computer_home) {
        Ok(directory) => McpHost::open_with_default_cwd(directory, Some(config.workspace.clone())),
        Err(error) => McpHost::unavailable(format!(
            "cannot determine this Computer's configuration directory: {error}"
        )),
    });
    if let Some(error) = mcp.config_error() {
        tracing::warn!(
            target: "neha::computer::mcp",
            error = %error,
            directory = %mcp.directory().display(),
            "the Computer MCP configuration is unusable; Computer MCP tools stay disabled until the file is fixed"
        );
    }
    let hello_workspace =
        neha_computer::local::normalize_dos_path(&active_workspace_path(&active_workspace));
    // A Local Computer reports the managed office Python interpreter the
    // Desktop's background installer verified under `~/.neha/runtime/office`.
    // A Hosted Worker runs in a container and serves no host runtime, and
    // `NEHA_OFFICE_RUNTIME=0` — the switch that stops the Desktop's
    // installation — also hides a runtime an earlier install left behind.
    // The shared probe owns the switch and receipt check; the Worker check
    // stays here because only a Local Computer has a machine home to report.
    let office_python = if worker {
        None
    } else {
        neha_computer::local::office_runtime::managed_office_python()
            .map(|path| path.to_string_lossy().into_owned())
    };
    let update_capability = if worker {
        None
    } else if desktop_managed {
        Some(crate::ComputerUpdateCapability::DesktopApp)
    } else {
        let trust_space_builds = super::update_engine::TrustPolicy::from_env()
            .with_trust_space_builds(config.trust_space_builds)
            .trust_space_builds;
        Some(super::update::detect_update_capability_with_trust(
            trust_space_builds,
        ))
    };
    // A Hosted Worker's image tools are fixed facts of its container; report
    // them in the greeting. A Local Computer keeps its previous wire shape.
    let worker_tools = if worker {
        neha_computer::local::worker_tool_capabilities()
    } else {
        Vec::new()
    };
    let build_hello = |version: u32| DeviceFrame::Hello {
        version,
        min_version: (!worker).then_some(MIN_SPACE_CHANNEL_VERSION),
        computer: config.computer.clone(),
        workspace: hello_workspace.to_string_lossy().into_owned(),
        // A worker's container is its fence. A Local Computer executes
        // natively, so it reports that honestly and the Space governs it with
        // the owner's execution policy and its approvals instead.
        sandbox: worker,
        // A worker's container is the fence and serves no granted folders,
        // full access, or run directory. A Local Computer accepts the run
        // directory; its access fields stay on the wire for v18 compatibility.
        supports_grants: Some(false),
        supports_full_access: Some(!worker),
        supports_cwd: Some(!worker),
        supports_screen: Some(supports_screen),
        supports_local_viewing: !worker && supports_screen,
        supports_local_control: local_control,
        supports_app_control: apps,
        app_control_driver: Some(app_control_driver),
        // A Hosted desktop types text through the X keyboard map; a Local one
        // only when control is actually available, so a read-only Local screen
        // never advertises text input (or a Vault fill gated on it). On Local
        // Linux X11 the map covers its first two XKB levels; a character
        // beyond them is refused as one unsupported event.
        supports_text_input: worker || local_control,
        supports_horizontal_wheel: true,
        supports_app_scroll_target: true,
        os: platform_os(),
        read_isolation: None,
        permissions: permissions.clone(),
        path_style: Some(workspace_path_style(&hello_workspace)),
        // A worker reaches the Space on a private deployment address and
        // keeps the deployment variable for its Bot environment; a Local
        // Computer reports the origin it actually serves.
        origin: (!worker).then(|| config.space_url.clone()),
        connection: Some(connection.clone()),
        mcp_servers: mcp.servers(),
        mcp_error: mcp.config_error(),
        office_python: office_python.clone(),
        app_version: Some(neha::build_info::APP_VERSION.to_owned()),
        build_id: neha::build_info::build_id().map(str::to_owned),
        target_triple: Some(env!("NEHA_TARGET_TRIPLE").to_owned()),
        // A Hosted Worker is replaced by its Supervisor, never by an update
        // instruction from the Space.
        update_capability: update_capability.clone(),
        capabilities: hello_capabilities(version, worker, &worker_tools, desktop_managed),
        max_background_processes: Some(processes.max_background_per_computer()),
        max_background_processes_pinned: Some(config.max_background_processes_pinned),
        desktop_auto_install: desktop_auto_install_fact(
            worker,
            desktop_managed,
            std::env::var("NEHA_DESKTOP_AUTO_INSTALL").ok().as_deref(),
        ),
        desktop_power: desktop_power_fact(worker, desktop_managed, &desktop_power),
    };
    let hello_frame = build_hello(CHANNEL_VERSION);
    let hello = send(&mut socket, &hello_frame, timings.write_timeout);
    if channel_step(&mut stopped, hello).await?.is_none() {
        return Ok(());
    }
    // The greeting is not a connection until the Space says it accepted it:
    // an old Space, a proxy answering for it, or a Space that registered a
    // different Computer must not reset the retry pace.
    let welcome = match channel_step(&mut stopped, wait_for_welcome(&mut socket, CHANNEL_VERSION))
        .await
    {
        Ok(Some(welcome)) => welcome,
        Ok(None) => return Ok(()),
        Err(error) => {
            // An older Space (v28..v30) that does not read `min_version`
            // refuses a newer Local Computer with `HelloRejected(SpaceOutdated)`
            // naming its own channel window. When that window overlaps ours,
            // fall back once to the Space's channel version without surfacing
            // a transient `space_outdated` failure.
            let fallback = (!worker)
                .then(|| error.downcast_ref::<VersionRejected>())
                .flatten()
                .filter(|rejected| rejected.reason == "space_outdated")
                .and_then(|rejected| {
                    let space_channel = rejected.space_channel_version?;
                    let space_min = rejected.min_channel_version?;
                    ((MIN_SPACE_CHANNEL_VERSION..CHANNEL_VERSION).contains(&space_channel)
                        && space_channel >= space_min)
                        .then_some((space_channel, rejected.space_version.clone()))
                });
            let Some((negotiated_version, space_version)) = fallback else {
                return Err(error);
            };
            tracing::info!(
                target: "neha::computer",
                event = "computer.channel.negotiated",
                space_key = %config.space_key,
                space_url = %config.space_url,
                computer_id = %config.computer,
                requested_version = CHANNEL_VERSION,
                negotiated_version,
                space_version = space_version.as_deref().unwrap_or(""),
                "the Space runs an older compatible channel version; reconnecting at the negotiated version"
            );
            let retry_request = build_request()?;
            let reconnecting = async move {
                connect_websocket_with_timeout(
                    retry_request,
                    Some(frame_limit),
                    true,
                    timings.connect_timeout,
                )
                .await
                .context(SPACE_UNREACHABLE)
            };
            let Some((retry_socket, _)) = channel_step(&mut stopped, reconnecting).await? else {
                return Ok(());
            };
            socket = retry_socket;
            let retry_hello = build_hello(negotiated_version);
            if channel_step(
                &mut stopped,
                send(&mut socket, &retry_hello, timings.write_timeout),
            )
            .await?
            .is_none()
            {
                return Ok(());
            }
            let Some(welcome) = channel_step(
                &mut stopped,
                wait_for_welcome(&mut socket, negotiated_version),
            )
            .await?
            else {
                return Ok(());
            };
            welcome
        }
    };
    let space_channel_version = welcome
        .space_channel_version
        .or(Some(welcome.negotiated_channel_version));
    // An update this executable owes a report for is settled on the first
    // acknowledged greeting, before either loop takes the socket: the report
    // travels only when the Space understands remote update frames, while the
    // rollback deadline is always cleared once the Space accepts the channel.
    if !handshake
        .settle(
            &mut socket,
            &mut stopped,
            welcome
                .space_capabilities
                .supports(REMOTE_UPDATE_CAPABILITY),
            timings.write_timeout,
        )
        .await?
    {
        return Ok(());
    }
    if welcome.mode == WelcomeMode::UpdateOnly {
        // The Space made this Computer a maintenance-only peer: it cannot run
        // work until Neha is updated, but the Space can still keep it alive
        // and deliver an update. Report the human truth once for the Desktop
        // shell and logs, then answer heartbeats and update requests instead
        // of entering the working loop.
        tracing::error!(
            target: "neha::computer",
            event = "computer.update_required",
            space_key = %config.space_key,
            space_url = %config.space_url,
            computer_id = %config.computer,
            reason = "version_mismatch",
            "this Computer's Neha is too old to work with this Space; update Neha on this computer. Staying connected on the maintenance channel"
        );
        emit_desktop_event(DesktopControlEvent::UpdateRequired {
            reason: "version_mismatch".to_owned(),
        });
        return serve_maintenance(
            socket,
            &mut stopped,
            config,
            work,
            space_channel_version,
            timings,
            computer_home,
            desktop_managed,
            desktop_inbound.as_ref(),
        )
        .await;
    }
    acknowledged.store(true, Ordering::Relaxed);
    println!("Connected to {}.", config.display_space_url());
    if !worker {
        tracing::debug!(target: "neha::computer::status", event = "computer.connected",
            space_key = %config.space_key, space_url = %config.space_url,
            computer_id = %config.computer, "Local Computer connected");
        emit_desktop_event(DesktopControlEvent::Connected);
        if let Some(space_version) = welcome.space_version.as_deref()
            && neha::computer::classify_computer_build(
                CHANNEL_VERSION,
                Some(neha::build_info::APP_VERSION),
                neha::build_info::build_id(),
                space_channel_version.unwrap_or(CHANNEL_VERSION),
                space_version,
                welcome.space_build_id.as_deref(),
                false,
            )
            .needs_update()
        {
            tracing::debug!(
                target: "neha::computer::status",
                event = "computer.update_available",
                space_key = %config.space_key,
                space_url = %config.space_url,
                computer_id = %config.computer,
                app_version = neha::build_info::APP_VERSION,
                space_version = space_version,
                build_id = neha::build_info::build_id().unwrap_or(""),
                space_build_id = welcome.space_build_id.as_deref().unwrap_or(""),
                "an update is available for this Computer"
            );
            emit_desktop_event(DesktopControlEvent::UpdateAvailable);
        }
    }

    let result = serve_channel(ChannelDeps {
        config,
        hidden,
        denied,
        worker,
        socket,
        runtimes,
        processes,
        local_apps,
        local_control,
        stop,
        machine,
        screen_input: None,
        desktops_override: None,
        mcp,
        active_workspace,
        workspace_history,
        workspace_store,
        work,
        space_channel_version,
        timings,
        computer_home: computer_home.map(Path::to_path_buf),
        desktop_managed,
        desktop_inbound,
        desktop_power,
    })
    .await;
    if !worker {
        tracing::debug!(target: "neha::computer::status", event = "computer.disconnected",
            space_key = %config.space_key, space_url = %config.space_url,
            computer_id = %config.computer, "Local Computer disconnected");
        emit_desktop_event(DesktopControlEvent::Disconnected);
    }
    result
}

/// Returns the directory holding this Computer's `mcp.json`.
///
/// `NEHA_COMPUTER_HOME` / the platform's configuration directory is the
/// owner's Computer home. A process without one never falls back to the
/// Workspace directory, which a Bot can write.
fn mcp_directory(_config: &Config, computer_home: Option<&Path>) -> Result<PathBuf> {
    match computer_home {
        Some(path) => Ok(path.to_path_buf()),
        None => super::config::config_directory(),
    }
}

/// Cancels one in-flight connection step when the daemon stops. The caller
/// awaits this function before the Tokio runtime shuts down, so a DNS future
/// cannot be left for a shutdown callback to poll without a runtime context.
async fn channel_step<T>(
    stopped: &mut watch::Receiver<bool>,
    step: impl std::future::Future<Output = Result<T>>,
) -> Result<Option<T>> {
    if *stopped.borrow_and_update() {
        return Ok(None);
    }
    tokio::select! {
        biased;
        _ = stopped.changed() => Ok(None),
        result = step => result.map(Some),
    }
}

/// Waits for the Space's acknowledgement, ignoring heartbeats.
///
/// One deadline covers the whole greeting: a Space that only sends heartbeats
/// cannot keep a daemon waiting forever.
async fn wait_for_welcome(socket: &mut Socket, attempted_version: u32) -> Result<Welcome> {
    let deadline = std::time::Instant::now() + HELLO_ACK_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            bail!("the Space did not acknowledge the greeting");
        }
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .context("the Space did not acknowledge the greeting")?
            .context("the Space closed the channel during the greeting")?
            .context("the channel failed during the greeting")?;
        match message {
            Message::Text(text) => match serde_json::from_str::<HostFrame>(text.as_str()) {
                Ok(HostFrame::Welcome {
                    mode,
                    space_version,
                    space_build_id,
                    space_channel_version,
                    negotiated_channel_version,
                    capabilities,
                    ..
                }) => {
                    let negotiated = negotiated_channel_version.unwrap_or_else(|| {
                        space_channel_version
                            .map_or(attempted_version, |space| attempted_version.min(space))
                    });
                    let space_capabilities =
                        ChannelCapabilities::from_negotiated(negotiated, &capabilities);
                    return Ok(Welcome {
                        mode: match mode {
                            None | Some(neha_computer::channel::ChannelMode::Full) => {
                                WelcomeMode::Full
                            }
                            Some(neha_computer::channel::ChannelMode::UpdateOnly) => {
                                WelcomeMode::UpdateOnly
                            }
                        },
                        space_version,
                        space_build_id,
                        space_channel_version,
                        negotiated_channel_version: negotiated,
                        space_capabilities,
                    });
                }
                Ok(HostFrame::HelloRejected {
                    reason,
                    space_version,
                    space_channel_version,
                    min_channel_version,
                }) => {
                    let reason = match reason {
                        neha_computer::channel::HelloRejectReason::VersionMismatch => {
                            "version_mismatch"
                        }
                        neha_computer::channel::HelloRejectReason::SpaceOutdated => {
                            "space_outdated"
                        }
                    };
                    return Err(VersionRejected {
                        reason,
                        detail: format!(
                            "the Space (version {space_version}, channel {space_channel_version}, minimum {min_channel_version}) refused this Computer's channel version ({reason})"
                        ),
                        space_version: Some(space_version),
                        space_channel_version: Some(space_channel_version),
                        min_channel_version: Some(min_channel_version),
                    }
                    .into());
                }
                Ok(HostFrame::Ping) => continue,
                Ok(other) => bail!("the Space sent {other:?} before acknowledging the greeting"),
                Err(error) => bail!("the Space's greeting answer is not a frame: {error}"),
            },
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => {
                continue;
            }
            Message::Close(Some(frame)) => {
                let reason = frame.reason.as_str().trim().to_owned();
                let detail = if reason.is_empty() {
                    "the Space closed the channel during the greeting".to_owned()
                } else {
                    format!("the Space closed the channel during the greeting: {reason}")
                };
                if let Some(rejection) = close_version_rejection(&frame) {
                    return Err(VersionRejected {
                        reason: rejection,
                        detail,
                        space_version: None,
                        space_channel_version: None,
                        min_channel_version: None,
                    }
                    .into());
                }
                bail!("{detail}");
            }
            Message::Close(None) => bail!("the Space closed the channel during the greeting"),
        }
    }
}

/// Keeps an `update_only` maintenance channel alive until it ends.
///
/// The Computer answers the Space's heartbeats with Pongs and serves the
/// update requests the Space sends, and nothing else: it never enters the
/// working frame loop, so no work can reach a Computer whose protocol cannot
/// carry it. An update runs beside the heartbeat loop, because a download can
/// outlast the Space's idle timeout. The maintenance channel ending returns an
/// [`UpdateRequired`] error so the daemon retries at the wide backoff pace.
#[allow(clippy::too_many_arguments)]
async fn serve_maintenance(
    socket: Socket,
    stopped: &mut watch::Receiver<bool>,
    config: &Config,
    work: Arc<super::work::WorkTracker>,
    space_channel_version: Option<u32>,
    timings: ChannelTimings,
    computer_home_override: Option<&Path>,
    desktop_managed: bool,
    desktop_inbound: Option<&tokio::sync::broadcast::Sender<DesktopInboundEvent>>,
) -> Result<()> {
    let (mut sink, mut stream) = socket.split();
    let closed = |detail: String| -> anyhow::Error { UpdateRequired { detail }.into() };
    let (outgoing, outgoing_rx) = mpsc::channel::<(String, usize)>(CHANNEL_QUEUE);
    let (flush_tx, flush_rx) = mpsc::unbounded_channel::<tokio::sync::oneshot::Sender<()>>();
    let outbound_bytes = Arc::new(AtomicUsize::new(0));
    let outbound = Outbound::new(
        outgoing,
        Arc::clone(&outbound_bytes),
        flush_tx,
        timings.write_timeout,
    );
    let mut outgoing_rx = outgoing_rx;
    let mut flush_rx = flush_rx;
    // Ends the update task with this channel, whichever way it ends; the
    // daemon's own stop would leave the task running through a reconnect.
    let (session_stop, _) = watch::channel(false);
    // The pending update record lives in the Computer home; a machine whose
    // home cannot be named keeps its heartbeat and refuses an update.
    let computer_home = computer_home_override
        .map(Path::to_path_buf)
        .or_else(|| super::config::config_directory().ok());
    let update_slot = UpdateSlot::default();
    let mut update_task: Option<(tokio::task::JoinHandle<()>, UpdateCommitGate)> = None;
    let result = loop {
        if *stopped.borrow_and_update() {
            break Ok(());
        }
        tokio::select! {
            biased;
            _ = stopped.changed() => break Ok(()),
            frame = outgoing_rx.recv() => {
                let Some((text, size)) = frame else { break Ok(()) };
                let sent = tokio::time::timeout(timings.write_timeout, sink.send(Message::Text(text.into()))).await;
                match sent {
                    Ok(Ok(())) => release_bytes(&outbound_bytes, size),
                    Ok(Err(error)) => break Err(closed(format!("the maintenance channel failed while sending an update frame: {error}"))),
                    Err(_) => break Err(closed("the maintenance channel write timed out".to_owned())),
                }
            }
            Some(ack) = flush_rx.recv() => {
                // Everything queued before the flush request goes first, so a
                // stage report reaches the Space before the process is
                // replaced behind it.
                let mut send_failed = false;
                while let Ok((text, size)) = outgoing_rx.try_recv() {
                    match tokio::time::timeout(timings.write_timeout, sink.send(Message::Text(text.into()))).await {
                        Ok(Ok(())) => release_bytes(&outbound_bytes, size),
                        _ => {
                            send_failed = true;
                            break;
                        }
                    }
                }
                if send_failed {
                    break Err(closed("the maintenance channel failed while flushing an update frame".to_owned()));
                }
                match tokio::time::timeout(timings.write_timeout, sink.flush()).await {
                    Ok(Ok(())) => {
                        let _ = ack.send(());
                    }
                    _ => break Err(closed("the maintenance channel failed while flushing".to_owned())),
                }
            }
            message = tokio::time::timeout(timings.silent_read_timeout, stream.next()) => {
                let message = match message {
                    Err(_) => {
                        break Err(closed(
                            "the Space stopped sending frames on the maintenance channel; the channel is half-open".to_owned(),
                        ));
                    }
                    Ok(message) => message,
                };
                match message {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<HostFrame>(text.as_str()) {
                            Ok(HostFrame::Ping) => {
                                let pong = serde_json::to_string(&DeviceFrame::Pong)?;
                                match tokio::time::timeout(
                                    timings.write_timeout,
                                    sink.send(Message::Text(pong.into())),
                                )
                                .await
                                {
                                    Ok(Ok(())) => {}
                                    Ok(Err(error)) => {
                                        break Err(closed(format!(
                                            "the maintenance channel failed while answering a heartbeat: {error}"
                                        )));
                                    }
                                    Err(_) => {
                                        break Err(closed(
                                            "the maintenance channel timed out while answering a heartbeat".to_owned(),
                                        ));
                                    }
                                }
                            }
                            // A repeated acknowledgement changes nothing.
                            Ok(HostFrame::Welcome { .. }) => {}
                            Ok(frame @ HostFrame::ApplyUpdate { .. }) => {
                                let request_id = frame.update_request_id().unwrap_or_default().to_owned();
                                let Some(permit) = update_slot.try_acquire() else {
                                    let _ = outbound.try_send(&DeviceFrame::UpdateProgress {
                                        request_id,
                                        stage: neha::computer::UpdateStage::Failed,
                                        progress_pct: None,
                                        message: Some("an update is already in progress on this Computer".to_owned()),
                                    });
                                    continue;
                                };
                                if let Some(computer_home) = computer_home.clone() {
                                    let commit = UpdateCommitGate::default();
                                    let channel = UpdateChannel {
                                        config: config.clone(),
                                        outbound: outbound.clone(),
                                        stop: session_stop.subscribe(),
                                        // A maintenance channel carries no work.
                                        busy: Arc::new(|| false),
                                        work: Arc::clone(&work),
                                        computer_home,
                                        worker: false,
                                        space_channel_version,
                                        permit,
                                        commit: commit.clone(),
                                        mcp: None,
                                        desktop_managed,
                                        desktop_inbound: desktop_inbound.map(|tx| tx.subscribe()),
                                        update_capability: None,
                                        desktop_event: None,
                                    };
                                    update_task = Some((
                                        tokio::spawn(update_task::serve_update(channel, frame)),
                                        commit,
                                    ));
                                } else {
                                    drop(permit);
                                    let _ = outbound.try_send(&DeviceFrame::UpdateProgress {
                                        request_id,
                                        stage: neha::computer::UpdateStage::Failed,
                                        progress_pct: None,
                                        message: Some("the Computer home is not usable; set NEHA_COMPUTER_HOME".to_owned()),
                                    });
                                }
                            }
                            Ok(other) => {
                                break Err(closed(format!(
                                    "the Space sent {other:?} on the maintenance channel instead of a heartbeat"
                                )));
                            }
                            Err(error) => {
                                break Err(closed(format!(
                                    "the Space sent a frame the maintenance channel cannot decode: {error}"
                                )));
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    Some(Ok(Message::Binary(_))) => {
                        break Err(closed(
                            "the Space sent a binary frame on the maintenance channel".to_owned(),
                        ));
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let detail = frame
                            .map(|frame| frame.reason.as_str().trim().to_owned())
                            .filter(|reason| !reason.is_empty())
                            .map_or_else(
                                || "the Space closed the maintenance channel".to_owned(),
                                |reason| format!("the Space closed the maintenance channel: {reason}"),
                            );
                        break Err(closed(detail));
                    }
                    Some(Err(error)) => {
                        break Err(closed(format!(
                            "the maintenance channel failed: {error}"
                        )));
                    }
                    None => {
                        break Err(closed(
                            "the Space closed the maintenance channel".to_owned(),
                        ));
                    }
                }
            }
        }
    };
    session_stop.send_replace(true);
    if let Some((task, commit)) = update_task {
        if commit.try_abort() {
            task.abort();
        }
        let _ = task.await;
    }
    result
}

/// Everything one connected channel serves with.
pub(super) struct ChannelDeps<'a> {
    pub(super) config: &'a Config,
    pub(super) hidden: &'a [PathBuf],
    pub(super) denied: &'a [PathBuf],
    pub(super) worker: bool,
    pub(super) socket: Socket,
    pub(super) runtimes: Runtimes,
    pub(super) processes: Arc<crate::ProcessManager>,
    pub(super) local_apps: Arc<LocalApps>,
    pub(super) local_control: bool,
    pub(super) stop: watch::Sender<bool>,
    pub(super) machine: Option<MachineControls>,
    pub(super) screen_input: Option<Arc<dyn ScreenInput>>,
    pub(super) desktops_override: Option<Arc<Desktops>>,
    pub(super) mcp: Arc<McpHost>,
    pub(super) active_workspace: Arc<RwLock<PathBuf>>,
    pub(super) workspace_history: Arc<Mutex<HashSet<PathBuf>>>,
    pub(super) workspace_store: Option<WorkspaceStore>,
    pub(super) work: Arc<super::work::WorkTracker>,
    pub(super) space_channel_version: Option<u32>,
    pub(super) timings: ChannelTimings,
    pub(super) computer_home: Option<PathBuf>,
    pub(super) desktop_managed: bool,
    pub(super) desktop_inbound: Option<tokio::sync::broadcast::Sender<DesktopInboundEvent>>,
    pub(super) desktop_power: DesktopPowerCell,
}

/// How many Computer MCP requests one channel runs at once.
///
/// A request may wait on an MCP server; past this bound the reader refuses
/// another immediately instead of growing the task set without limit.
const MAX_IN_FLIGHT_MCP_TASKS: usize = CHANNEL_QUEUE;

/// How many control frames may wait for the serial control worker.
const CONTROL_QUEUE: usize = 16;

/// The channel-scoped resources its writer, control worker, reader, and action
/// worker share after the channel is set up.
struct ChannelShared {
    config: Config,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    worker: bool,
    outbound_bytes: Arc<AtomicUsize>,
    inbound_bytes: Arc<AtomicUsize>,
    cancels: Arc<CancelTracker>,
    screens: Screens,
    controls: Controls,
    draining: Draining,
    desktops: Arc<Desktops>,
    local_apps: Arc<LocalApps>,
    activities: Activities,
    desktop_starts: Arc<tokio::sync::Mutex<()>>,
    runtimes: Runtimes,
    active_workspace: Arc<RwLock<PathBuf>>,
    workspace_history: Arc<Mutex<HashSet<PathBuf>>>,
    workspace_store: Option<WorkspaceStore>,
    work: Arc<super::work::WorkTracker>,
    local_control: bool,
    current: Arc<Mutex<Option<Arc<LocalRuntime>>>>,
    processes: Arc<crate::ProcessManager>,
    process_tasks: Arc<super::process::ProcessTasks>,
    mcp: Arc<McpHost>,
    stop: watch::Sender<bool>,
    flush: mpsc::UnboundedSender<tokio::sync::oneshot::Sender<()>>,
    writer_failed: Arc<AtomicBool>,
    /// The serial worker's queue, so an update can tell whether work is
    /// still waiting to run.
    frames: mpsc::Sender<(HostFrame, usize)>,
    /// The newest channel version the connected Space reported in its greeting.
    space_channel_version: Option<u32>,
    timings: ChannelTimings,
    computer_home: Option<PathBuf>,
    desktop_managed: bool,
    desktop_inbound: Option<tokio::sync::broadcast::Sender<DesktopInboundEvent>>,
    desktop_power: DesktopPowerCell,
}

/// One control frame the serial control worker applies in order.
enum ControlRequest {
    /// A Hosted Worker's recorded screen size restated on reconnect.
    ScreenGeometry {
        geometry: ScreenGeometry,
        sequence: u64,
    },
    /// A Space request to change the recorded screen size.
    SetScreenGeometry {
        id: u64,
        geometry: ScreenGeometry,
        sequence: u64,
    },
    /// A Local Computer's working-directory change.
    SetWorkspace { id: u64, workspace: String },
    /// A Local Computer's background-process limit change.
    SetMaxBackgroundProcesses { id: u64, limit: usize },
}

/// Serves one open channel: reads frames, runs them one at a time, and kills
/// the running action as soon as the Space goes away.
///
/// Both directions are bounded and byte-budgeted. A Space that stops reading,
/// or sends faster than this machine can run, can only fill a queue; when a
/// queue or a budget fills, the channel is treated as broken and dropped, and
/// the worker's action dies with it. Socket writes have a deadline for the
/// same reason.
pub(super) async fn serve_channel(deps: ChannelDeps<'_>) -> Result<()> {
    let ChannelDeps {
        config,
        hidden,
        denied,
        worker,
        socket,
        runtimes,
        processes,
        local_apps,
        local_control,
        stop,
        machine,
        screen_input,
        desktops_override,
        mcp,
        active_workspace,
        workspace_history,
        workspace_store,
        work,
        space_channel_version,
        timings,
        computer_home,
        desktop_managed,
        desktop_inbound,
        desktop_power,
    } = deps;
    let (sink, stream) = socket.split();
    let outbound_bytes = Arc::new(AtomicUsize::new(0));
    let (answers, outgoing) = mpsc::channel::<(String, usize)>(CHANNEL_QUEUE);
    // A reconnect first learns what survived the previous connection: the
    // background sessions' metadata and the boundary each stream stopped at.
    // The frame is queued before the writer starts and before any event can
    // be forwarded, so the Space reads it first.
    let sync = serde_json::to_string(&DeviceFrame::ProcessSync {
        sessions: processes.sync_sessions(),
    })
    .context("cannot describe the background sessions")?;
    let size = sync.len();
    let announced = within_byte_budget(&outbound_bytes, OUTBOUND_QUEUE_BYTES, size)
        && answers.try_send((sync, size)).is_ok();
    if !announced {
        release_bytes(&outbound_bytes, size);
        return Err(anyhow::anyhow!(
            "the Computer could not announce its background sessions"
        ));
    }
    let writer_failed = Arc::new(AtomicBool::new(false));
    // A close that must not lose an answer (a refusal the Space is waiting for)
    // asks the writer to flush everything already queued before the socket
    // goes away.
    let (flush_tx, flush_rx) = mpsc::unbounded_channel::<tokio::sync::oneshot::Sender<()>>();
    let mut writer = spawn_writer(
        sink,
        outgoing,
        flush_rx,
        Arc::clone(&outbound_bytes),
        stop.clone(),
        Arc::clone(&writer_failed),
        timings.write_timeout,
    );

    // A screen outlives one view: the desktop it shows keeps the Bot's browser
    // profile, and this channel owns every desktop it started, so the end of
    // the channel ends them (Law 7).
    let desktops = desktops_override.unwrap_or_else(|| {
        Arc::new(
            Desktops::new(
                config.workspace.clone(),
                DesktopSettings::from_environment(),
            )
            .with_browser_proxy(worker),
        )
    });
    let screens: Screens = Arc::new(Mutex::new(HashMap::new()));
    let controls: Controls = Arc::new(Mutex::new(
        ControlState::new(!worker)
            .with_space(config)
            .with_machine(machine),
    ));
    // Viewer input runs on its own blocking worker, never in the reader.
    let input = screen_input.unwrap_or_else(|| {
        if worker {
            hosted_input(Arc::clone(&desktops))
        } else {
            local_input()
        }
    });
    let injector = Injector::start(
        !worker,
        Arc::clone(&controls),
        input,
        Arc::clone(&screens),
        answers.clone(),
        Arc::clone(&outbound_bytes),
        tokio::runtime::Handle::try_current().ok(),
    );
    if let Ok(mut state) = controls.lock() {
        state.attach_injector(injector.handle());
    }
    let fatal = injector.fatal_signal();
    let draining: Draining = Arc::new(Mutex::new(Vec::new()));
    let activities: Activities = Arc::new(Mutex::new(HashMap::new()));
    // One lock per channel: every viewer and screen action on this Computer
    // starts its desktop through it, so the held-desktop bound cannot be
    // exceeded by two starts that both saw room.
    let desktop_starts: Arc<tokio::sync::Mutex<()>> = Arc::new(tokio::sync::Mutex::new(()));
    // The manager outlives this channel: it began with the daemon process, and
    // it keeps the background sessions a previous connection started. This
    // channel attaches to its events after the greeting, so nothing published
    // between two connections is lost.
    let events = processes.attach_events();
    // Exited background sessions keep their output for the retention window so
    // a wake can still be read. Without a start or a reconnect nothing else
    // would ever reclaim them, so the channel that owns this daemon's lifetime
    // runs the timeout while it is connected.
    let background_reaper = tokio::spawn({
        let processes = Arc::clone(&processes);
        async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                processes.reclaim_expired_background();
            }
        }
    });
    let mut event_task = spawn_event_forwarder(
        events,
        Arc::clone(&processes),
        answers.clone(),
        Arc::clone(&outbound_bytes),
        stop.clone(),
    );
    let process_tasks: Arc<super::process::ProcessTasks> =
        Arc::new(super::process::ProcessTasks::default());
    let (frames, incoming) = mpsc::channel::<(HostFrame, usize)>(CHANNEL_QUEUE);
    let (control_tx, control_rx) = mpsc::channel::<ControlRequest>(CONTROL_QUEUE);
    let (geometry_applied_tx, geometry_applied_rx) = watch::channel(0_u64);
    let mcp_reaper = mcp.spawn_reaper();
    let inbound_bytes = Arc::new(AtomicUsize::new(0));
    // The runtime of the action the worker is running, so the worker can stop
    // it without waiting for `execute` to return. The worker is the one task
    // that owns the child process; the reader only signals it.
    let current: Arc<Mutex<Option<Arc<LocalRuntime>>>> = Arc::new(Mutex::new(None));
    let cancels = Arc::new(CancelTracker::default());
    let shared = Arc::new(ChannelShared {
        config: config.clone(),
        hidden: hidden.to_vec(),
        denied: denied.to_vec(),
        worker,
        outbound_bytes: Arc::clone(&outbound_bytes),
        inbound_bytes: Arc::clone(&inbound_bytes),
        cancels: Arc::clone(&cancels),
        screens: Arc::clone(&screens),
        controls: Arc::clone(&controls),
        draining: Arc::clone(&draining),
        desktops: Arc::clone(&desktops),
        local_apps: Arc::clone(&local_apps),
        activities: Arc::clone(&activities),
        desktop_starts: Arc::clone(&desktop_starts),
        runtimes: Arc::clone(&runtimes),
        active_workspace: Arc::clone(&active_workspace),
        workspace_history: Arc::clone(&workspace_history),
        workspace_store: workspace_store.clone(),
        work,
        local_control,
        current: Arc::clone(&current),
        processes: Arc::clone(&processes),
        process_tasks: Arc::clone(&process_tasks),
        mcp: Arc::clone(&mcp),
        stop: stop.clone(),
        flush: flush_tx,
        writer_failed: Arc::clone(&writer_failed),
        frames: frames.clone(),
        space_channel_version,
        timings,
        computer_home,
        desktop_managed,
        desktop_inbound,
        desktop_power,
    });
    let mut control_worker = spawn_control_worker(
        Arc::clone(&shared),
        answers.clone(),
        control_rx,
        geometry_applied_tx,
    );
    let mut reader = spawn_reader(
        Arc::clone(&shared),
        answers.clone(),
        stream,
        frames,
        fatal,
        control_tx,
        geometry_applied_rx,
    );
    let mut worker = spawn_action_worker(Arc::clone(&shared), answers.clone(), incoming);

    // Observe every task, not only the reader. A panicking action task used to
    // sit unnoticed while the reader waited forever; a panicking writer could
    // leave the reader blocked on a socket nobody would close.
    let (completed_result, mut panic, index) = tokio::select! {
        biased;
        result = &mut reader => {
            let panic = matches!(&result, Err(error) if error.is_panic());
            let result = match result {
                Ok(result) => result,
                Err(error) => Err(channel_join_error(error)),
            };
            (result, panic, 0)
        }
        result = &mut worker => {
            let panic = matches!(&result, Err(error) if error.is_panic());
            let result = match result {
                Ok(()) => Ok(()),
                Err(error) => Err(channel_join_error(error)),
            };
            (result, panic, 1)
        }
        result = &mut control_worker => {
            let panic = matches!(&result, Err(error) if error.is_panic());
            let result = match result {
                Ok(result) => result,
                Err(error) => Err(channel_join_error(error)),
            };
            (result, panic, 2)
        }
        result = &mut writer => {
            let panic = matches!(&result, Err(error) if error.is_panic());
            let result = match result {
                Ok(()) => Ok(()),
                Err(error) => Err(channel_join_error(error)),
            };
            (result, panic, 3)
        }
    };
    stop.send_replace(true);
    // Stop any in-flight injection immediately: a long text submission must
    // not keep typing after the channel went away.
    injector.cancel_all();
    // Detach before waiting for anything: the socket is gone, so every event
    // published from here on must go to the offline queue for the next
    // connection. Waiting for the process tasks first would leave a window in
    // which their exits are published to a sender nobody will read.
    processes.detach_events();
    // Every process-frame task ends now: a start still waiting for its first
    // output must not outlive the channel it would answer, and its ticket
    // then kills the process it made.
    process_tasks.abort_and_join().await;
    background_reaper.abort();
    let joined = finish_channel_task(&mut event_task).await;
    if matches!(&joined, Err(error) if error.is_panic()) {
        panic = true;
    }
    let mut completed_result = Some(completed_result);
    let mut reader_result = if index == 0 {
        completed_result.take()
    } else {
        None
    };
    if index != 0 {
        let joined = finish_channel_task(&mut reader).await;
        if matches!(&joined, Err(error) if error.is_panic()) {
            panic = true;
        }
        reader_result = Some(joined_reader_result(joined));
    }
    if index != 1 {
        let joined = finish_channel_task(&mut worker).await;
        if matches!(&joined, Err(error) if error.is_panic()) {
            panic = true;
        }
    }
    // The control worker may still be queueing an answer: join it while the
    // answer queue is still open, and remember its error so a reader that only
    // stopped because the daemon asked it to cannot hide it.
    let control_result = if index == 2 {
        completed_result
            .take()
            .expect("the completed control worker result")
    } else {
        let (result, panicked) =
            joined_control_result(finish_channel_task(&mut control_worker).await);
        if panicked {
            panic = true;
        }
        result
    };
    // The reader and worker are gone, so the executor is too: stop its
    // blocking worker (which holds an answer sender) and close any portal
    // input session before the writer is allowed to drain to EOF.
    injector.shutdown().await;
    // The reader and worker have dropped their senders. Closing the original
    // sender lets the writer observe EOF immediately instead of waiting for
    // its cancellation timeout on every normal channel shutdown.
    drop(answers);
    if index != 3 {
        let joined = finish_channel_task(&mut writer).await;
        if matches!(&joined, Err(error) if error.is_panic()) {
            panic = true;
        }
    }
    shutdown_screens(&desktops, &screens, &draining).await;
    // Close the resident native application-control connections; a helper
    // that does not confirm cleanup is logged here and trips the channel's
    // input circuit breaker.
    local_apps.shutdown().await;
    mcp_reaper.abort();
    mcp.shutdown().await;
    // Every Run-bound session this channel started ends with it: a Space that
    // left must not leave that Run's command running. The background sessions
    // keep running, because their whole point is to outlive the connection.
    let unconfirmed = processes.stop_run_bound_and_wait().await;
    if unconfirmed > 0 {
        // The runtime is about to stop scheduling, so a tree this Computer
        // could not confirm ended is reported instead of silently forgotten.
        return Err(UnconfirmedTrees(unconfirmed).into());
    }

    if panic {
        return Err(ChannelPanic.into());
    }
    // The writer's own failure is the channel's failure even when the stop it
    // triggered was observed first: the reader may have reported a stop before
    // the writer task finished, so the flag is read once more here.
    if writer_failed.load(Ordering::SeqCst) {
        return Err(anyhow::anyhow!("the channel writer failed"));
    }
    if let Some(result) = reader_result {
        // A reader that stopped only because the channel is ending must not
        // hide a real control-worker failure: the reader sees the stop the
        // control worker's error triggered.
        if matches!(&result, Err(error) if error.downcast_ref::<ChannelStopped>().is_some())
            && let Err(error) = control_result
        {
            return Err(error);
        }
        return result;
    }
    completed_result.expect("a non-reader channel task completed")
}

/// Starts the writer task that sends queued answers to the socket.
fn spawn_writer(
    sink: SplitSink<Socket, Message>,
    mut outgoing: mpsc::Receiver<(String, usize)>,
    mut flush_rx: mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<()>>,
    outbound_bytes: Arc<AtomicUsize>,
    stop: watch::Sender<bool>,
    writer_failed: Arc<AtomicBool>,
    write_timeout: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut sink = sink;
        loop {
            tokio::select! {
                biased;
                message = outgoing.recv() => {
                    let Some((text, size)) = message else {
                        // No frames left: satisfy a pending flush once the
                        // queue is empty, then end with the channel.
                        while let Ok(ack) = flush_rx.try_recv() {
                            let _ = ack.send(());
                        }
                        break;
                    };
                    // A Space that never drains its socket must not pin
                    // this task (or the answers behind it) forever.
                    let sent = tokio::time::timeout(
                        write_timeout,
                        sink.send(Message::Text(text.into())),
                    )
                    .await;
                    if !matches!(sent, Ok(Ok(()))) {
                        writer_failed.store(true, Ordering::SeqCst);
                        stop.send_replace(true);
                        break;
                    }
                    release_bytes(&outbound_bytes, size);
                }
                Some(ack) = flush_rx.recv() => {
                    let mut failed = false;
                    // Send everything queued before the flush request, then
                    // flush the socket, so the Space receives the answer
                    // the Computer is about to close behind.
                    while let Ok((text, size)) = outgoing.try_recv() {
                        let sent = tokio::time::timeout(
                            write_timeout,
                            sink.send(Message::Text(text.into())),
                        )
                        .await;
                        if !matches!(sent, Ok(Ok(()))) {
                            writer_failed.store(true, Ordering::SeqCst);
                            stop.send_replace(true);
                            failed = true;
                            break;
                        }
                        release_bytes(&outbound_bytes, size);
                    }
                    if failed {
                        break;
                    }
                    match tokio::time::timeout(write_timeout, sink.flush()).await {
                        Ok(Ok(())) => {
                            let _ = ack.send(());
                        }
                        _ => {
                            writer_failed.store(true, Ordering::SeqCst);
                            stop.send_replace(true);
                            break;
                        }
                    }
                }
                else => break,
            }
        }
    })
}

/// Starts the serial control worker that applies geometry and workspace
/// changes in the order the Space sent them.
fn spawn_control_worker(
    shared: Arc<ChannelShared>,
    answers: mpsc::Sender<(String, usize)>,
    mut requests: mpsc::Receiver<ControlRequest>,
    geometry_applied: watch::Sender<u64>,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let desktops = Arc::clone(&shared.desktops);
        let outbound_bytes = Arc::clone(&shared.outbound_bytes);
        let stop = shared.stop.clone();
        let mut stopped = stop.subscribe();
        loop {
            if *stopped.borrow() {
                break Ok(());
            }
            let request = tokio::select! {
                biased;
                _ = stopped.changed() => break Ok(()),
                request = requests.recv() => request,
            };
            let Some(request) = request else {
                break Ok(());
            };
            match request {
                ControlRequest::ScreenGeometry { geometry, sequence } => {
                    // Sizing runs here, before any control notice the Space
                    // sends after it, so a later action sees the resized
                    // desktop. A failure could not be restated on this channel,
                    // so the channel restarts and the Space restates the
                    // recorded size before any action reaches it.
                    if let Err(error) = desktops.set_geometry(geometry).await {
                        tracing::warn!(
                            target: "neha::computer",
                            event = "computer.screen.geometry_failed",
                            %error,
                            "a desktop could not change size"
                        );
                        break Err(anyhow::anyhow!(
                            "the Hosted screen size could not be applied on reconnect"
                        ));
                    }
                    geometry_applied.send_replace(sequence);
                }
                ControlRequest::SetScreenGeometry {
                    id,
                    geometry,
                    sequence,
                } => {
                    // The Space records the setting only after this
                    // acknowledgement, so it is sent once the resize has
                    // finished, with the refusal when one running desktop could
                    // not move.
                    let (answer, close) =
                        screen_geometry_answer(id, desktops.set_geometry(geometry).await);
                    // This is a request's answer, not an observation: wait for
                    // room instead of dropping it, so the Space never times out
                    // while the Worker has already resized.
                    if !queue_answer(&answers, &outbound_bytes, answer).await {
                        break Err(anyhow::anyhow!(
                            "the screen size answer could not be queued"
                        ));
                    }
                    if close {
                        // The Space is waiting for this refusal to explain why
                        // the link closes. Flush what was queued before the
                        // socket goes away.
                        let _ = flush_answers(&shared.flush, shared.timings.write_timeout).await;
                        // The Space closes the link on the error too; closing
                        // here makes the reconnect restate the recorded size
                        // even when the command was cancelled or the answer was
                        // not read.
                        break Err(anyhow::anyhow!(
                            "the Hosted screen size change failed; the channel restarts to restate the recorded size"
                        ));
                    }
                    geometry_applied.send_replace(sequence);
                }
                ControlRequest::SetWorkspace { id, workspace } => {
                    // The working-directory change is answered before the
                    // action queue: it must not wait behind a long shell
                    // command, and the Space records the new directory only
                    // after this acknowledgement.
                    let hidden = shared.hidden.clone();
                    let denied = shared.denied.clone();
                    let active_workspace = Arc::clone(&shared.active_workspace);
                    let history = Arc::clone(&shared.workspace_history);
                    let runtimes = Arc::clone(&shared.runtimes);
                    let store = shared.workspace_store.clone();
                    let worker = shared.worker;
                    let answer = match tokio::task::spawn_blocking(move || {
                        set_workspace_answer(
                            id,
                            &workspace,
                            &hidden,
                            &denied,
                            worker,
                            &active_workspace,
                            &history,
                            &runtimes,
                            store.as_ref(),
                        )
                    })
                    .await
                    {
                        Ok(answer) => answer,
                        Err(_) => {
                            break Err(anyhow::anyhow!("the working directory change task failed"));
                        }
                    };
                    if !queue_answer(&answers, &outbound_bytes, answer).await {
                        break Err(anyhow::anyhow!(
                            "the working directory answer could not be queued"
                        ));
                    }
                }
                ControlRequest::SetMaxBackgroundProcesses { id, limit } => {
                    let worker = shared.worker;
                    let pinned = shared.config.max_background_processes_pinned;
                    let processes = Arc::clone(&shared.processes);
                    let store = shared.workspace_store.clone();
                    let answer = match tokio::task::spawn_blocking(move || {
                        set_max_background_processes_answer(
                            id,
                            limit,
                            worker,
                            pinned,
                            &processes,
                            store.as_ref(),
                        )
                    })
                    .await
                    {
                        Ok(answer) => answer,
                        Err(_) => {
                            break Err(anyhow::anyhow!(
                                "the background process limit change task failed"
                            ));
                        }
                    };
                    if !queue_answer(&answers, &outbound_bytes, answer).await {
                        break Err(anyhow::anyhow!(
                            "the background process limit answer could not be queued"
                        ));
                    }
                }
            }
        }
    })
}

/// Starts the channel reader: it reads frames, serves control and screen
/// frames beside the action queue, and stops the channel when the link breaks.
#[allow(clippy::too_many_arguments)]
fn spawn_reader(
    shared: Arc<ChannelShared>,
    answers: mpsc::Sender<(String, usize)>,
    stream: SplitStream<Socket>,
    frames: mpsc::Sender<(HostFrame, usize)>,
    mut fatal: watch::Receiver<Option<String>>,
    control_tx: mpsc::Sender<ControlRequest>,
    geometry_applied: watch::Receiver<u64>,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let outbound_bytes = Arc::clone(&shared.outbound_bytes);
        let inbound_bytes = Arc::clone(&shared.inbound_bytes);
        let cancels = Arc::clone(&shared.cancels);
        let screens = Arc::clone(&shared.screens);
        let controls = Arc::clone(&shared.controls);
        let draining = Arc::clone(&shared.draining);
        let desktops = Arc::clone(&shared.desktops);
        let local_apps = Arc::clone(&shared.local_apps);
        let activities = Arc::clone(&shared.activities);
        let desktop_starts = Arc::clone(&shared.desktop_starts);
        let screen_config = shared.config.clone();
        let screen_hidden = shared.hidden.clone();
        let screen_denied = shared.denied.clone();
        let screen_runtimes = Arc::clone(&shared.runtimes);
        let reader_active_workspace = Arc::clone(&shared.active_workspace);
        let reader_workspace_history = Arc::clone(&shared.workspace_history);
        let screen_current = Arc::clone(&shared.current);
        let process_manager = Arc::clone(&shared.processes);
        let stop = shared.stop.clone();
        let writer_failed = Arc::clone(&shared.writer_failed);
        let reader_mcp = Arc::clone(&shared.mcp);
        let reader_process_tasks = Arc::clone(&shared.process_tasks);
        let reader_flush = shared.flush.clone();
        let queued_frames = shared.frames.clone();
        let worker = shared.worker;
        let local_control = shared.local_control;
        let mut desktop_power =
            desktop_power_fact(worker, shared.desktop_managed, &shared.desktop_power);
        let mut desktop_inbound = shared
            .desktop_inbound
            .as_ref()
            .map(tokio::sync::broadcast::Sender::subscribe);
        // Queue and process state complements the process-wide WorkTracker:
        // it catches work waiting to start as well as Run-bound sessions that
        // outlive one frame. Background sessions never hold an update up.
        let reader_busy: Arc<dyn Fn() -> bool + Send + Sync> = {
            let current = Arc::clone(&screen_current);
            let processes = Arc::clone(&process_manager);
            Arc::new(move || {
                current.lock().map_or(true, |running| running.is_some())
                    || queued_frames.max_capacity() > queued_frames.capacity()
                    || processes.run_bound_active()
            })
        };
        let _busy_registration = shared.work.register_busy_probe(Arc::clone(&reader_busy));
        let update_slot = UpdateSlot::default();
        let mut update_task: Option<(tokio::task::JoinHandle<()>, UpdateCommitGate)> = None;
        let mut geometry_applied = geometry_applied;
        let geometry_requested = AtomicU64::new(0);
        let mut stopped = stop.subscribe();
        let mut stream = stream;
        let mut probe = None;
        let mut reprobe_pending = false;
        let mut mcp_tasks = tokio::task::JoinSet::new();
        let mut releases = tokio::task::JoinSet::new();
        let mut release_pending = false;
        let observe = |frame| -> Result<()> {
            let text = serde_json::to_string(&frame)?;
            let size = text.len();
            if within_byte_budget(&outbound_bytes, OUTBOUND_QUEUE_BYTES, size)
                && answers.try_send((text, size)).is_err()
            {
                release_bytes(&outbound_bytes, size);
            }
            Ok(())
        };
        let result = loop {
            // `changed()` only reports a later change; a stop or fatal signal
            // that arrived before this task's first poll must still end the
            // reader cleanly instead of blocking until teardown aborts it.
            if *stopped.borrow() {
                if writer_failed.load(Ordering::SeqCst) {
                    break Err(anyhow::anyhow!("the channel writer failed"));
                }
                break Err(ChannelStopped.into());
            }
            if let Some(reason) = fatal.borrow().clone() {
                break Err(anyhow::anyhow!(reason));
            }
            let message = tokio::select! {
                biased;
                _ = stopped.changed() => {
                    // A writer that really failed ends the channel in
                    // failure; only a stop this daemon asked for is normal.
                    if writer_failed.load(Ordering::SeqCst) {
                        break Err(anyhow::anyhow!("the channel writer failed"));
                    }
                    break Err(ChannelStopped.into());
                }
                changed = fatal.changed() => {
                    // A control change or release could not be queued. The
                    // channel must not keep a stale control route: stop
                    // here and let teardown release every held key.
                    let reason = match changed {
                        Ok(()) => fatal.borrow().clone().unwrap_or_else(|| {
                            "the screen control queue stopped".to_owned()
                        }),
                        Err(_) => "the screen control queue stopped".to_owned(),
                    };
                    break Err(anyhow::anyhow!(reason));
                }
                permissions = async { probe.as_mut().expect("pending probe").await }, if probe.is_some() => {
                    probe = None;
                    if let Err(error) = observe(DeviceFrame::Permissions {
                        permissions,
                        desktop_power,
                    }) {
                        break Err(error);
                    }
                    if reprobe_pending
                        && let Some(work) = shared.work.try_start()
                    {
                        reprobe_pending = false;
                        let permissions_apps = Arc::clone(&local_apps);
                        probe = Some(Box::pin(permission_probe(work, permissions_apps)));
                    }
                    continue;
                }
                inbound = async { desktop_inbound.as_mut().expect("pending desktop inbound").recv().await }, if desktop_inbound.is_some() => {
                    let trigger_probe = match inbound {
                        Ok(DesktopInboundEvent::DesktopUnlocked | DesktopInboundEvent::DesktopLocked) => true,
                        Ok(DesktopInboundEvent::DesktopPower { keep_awake, prevent_auto_lock }) => {
                            let power = DesktopPowerState {
                                keep_awake,
                                prevent_auto_lock,
                            };
                            shared.desktop_power.set(Some(power));
                            desktop_power = Some(power);
                            true
                        }
                        Ok(DesktopInboundEvent::DesktopUpdateProgress { .. }) => false,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            desktop_inbound = None;
                            false
                        }
                    };
                    if trigger_probe {
                        if probe.is_some() {
                            reprobe_pending = true;
                        } else if let Some(work) = shared.work.try_start() {
                            let permissions_apps = Arc::clone(&local_apps);
                            probe = Some(Box::pin(permission_probe(work, permissions_apps)));
                        } else {
                            reprobe_pending = true;
                        }
                    }
                    continue;
                }
                // A finished Computer MCP request must leave the JoinSet
                // as soon as it is done: a long-lived connection that
                // lists or calls tools repeatedly would otherwise keep
                // every completed task handle and output forever.
                joined = mcp_tasks.join_next(), if !mcp_tasks.is_empty() => {
                    #[cfg(test)]
                    reader_mcp.record_task_reaped();
                    if let Some(Err(error)) = joined
                        && error.is_panic()
                    {
                        break Err(anyhow::anyhow!(
                            "a Computer MCP request task panicked"
                        ));
                    }
                    continue;
                }
                // One native-input release runs at a time; later requests
                // coalesce into a trailing release instead of piling up tasks.
                joined = releases.join_next(), if !releases.is_empty() => {
                    if matches!(&joined, Some(Err(error)) if error.is_panic()) {
                        break Err(anyhow::anyhow!(
                            "a native input release task panicked"
                        ));
                    }
                    if release_pending {
                        release_pending = false;
                        spawn_held_input_release(&mut releases, &local_apps);
                    }
                    continue;
                }
                message = tokio::time::timeout(shared.timings.silent_read_timeout, stream.next()) => match message {
                    Ok(message) => message,
                    // A Space that stopped answering is indistinguishable
                    // from a half-open link; end the channel so the daemon
                    // reconnects instead of waiting forever.
                    Err(_) => break Err(anyhow::anyhow!(
                        "the Space stopped sending frames; the channel is half-open"
                    )),
                },
            };
            match message {
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<HostFrame>(text.as_str()) {
                        // Observations run outside the action queue. Periodic
                        // queries must not pile up behind a long shell command.
                        Ok(HostFrame::Ping) => {
                            if let Err(error) = observe(DeviceFrame::Pong) {
                                break Err(error);
                            }
                        }
                        Ok(HostFrame::Cancel { id }) => {
                            cancels.cancel(id);
                            // A start is not an action the serial worker
                            // runs: its own task can commit and answer in
                            // the poll that first sees the tracker. The
                            // manager takes the Cancel at once, so the
                            // start's commit and its answer both refuse.
                            process_manager.cancel_request(id);
                            // Release any key or button the native helper
                            // still holds for this channel; failing to
                            // confirm marks native input unusable.
                            request_held_input_release(
                                &mut releases,
                                &mut release_pending,
                                &local_apps,
                            );
                            reader_mcp.cancel(id);
                        }
                        Ok(HostFrame::McpConfigGet { id }) => {
                            let _work = match shared.work.try_start() {
                                Some(guard) => guard,
                                None => {
                                    let refusal = DeviceFrame::McpConfig {
                                        id,
                                        servers: Vec::new(),
                                        error: Some(
                                            "this Computer is installing an update; the request was not started".to_owned(),
                                        ),
                                    };
                                    if !queue_answer(&answers, &outbound_bytes, refusal).await {
                                        break Err(anyhow::anyhow!(
                                            "the Computer MCP configuration refusal could not be queued"
                                        ));
                                    }
                                    continue;
                                }
                            };
                            // The owner's configuration is read from the
                            // daemon's own state; the Space never stores it.
                            let answer = match reader_mcp.config_entries() {
                                Ok(servers) => DeviceFrame::McpConfig {
                                    id,
                                    servers,
                                    error: None,
                                },
                                Err(error) => DeviceFrame::McpConfig {
                                    id,
                                    servers: Vec::new(),
                                    error: Some(error),
                                },
                            };
                            if !queue_answer(&answers, &outbound_bytes, answer).await {
                                break Err(anyhow::anyhow!(
                                    "the Computer MCP configuration answer could not be queued; closing the channel"
                                ));
                            }
                        }
                        Ok(HostFrame::McpConfigSet { id, servers }) => {
                            let _work = match shared.work.try_start() {
                                Some(guard) => guard,
                                None => {
                                    let refusal = DeviceFrame::McpConfig {
                                        id,
                                        servers: Vec::new(),
                                        error: Some(
                                            "this Computer is installing an update; the request was not started".to_owned(),
                                        ),
                                    };
                                    if !queue_answer(&answers, &outbound_bytes, refusal).await {
                                        break Err(anyhow::anyhow!(
                                            "the Computer MCP configuration refusal could not be queued"
                                        ));
                                    }
                                    continue;
                                }
                            };
                            // Validate, save atomically, and hot-reload before
                            // answering. A refused save leaves the running
                            // servers and their configuration untouched.
                            let (answer, saved) = match reader_mcp.replace_config(&servers).await {
                                Ok(servers) => (
                                    DeviceFrame::McpConfig {
                                        id,
                                        servers,
                                        error: None,
                                    },
                                    true,
                                ),
                                Err(error) => (
                                    DeviceFrame::McpConfig {
                                        id,
                                        servers: reader_mcp.config_entries().unwrap_or_default(),
                                        error: Some(error),
                                    },
                                    false,
                                ),
                            };
                            if !queue_answer(&answers, &outbound_bytes, answer).await {
                                break Err(anyhow::anyhow!(
                                    "the Computer MCP configuration answer could not be queued; closing the channel"
                                ));
                            }
                            if saved {
                                // The Space updates `computer.mcp_servers`
                                // from this inventory without a reconnect.
                                let inventory = DeviceFrame::McpInventoryUpdated {
                                    servers: reader_mcp.servers(),
                                    error: reader_mcp.config_error(),
                                };
                                if !queue_answer(&answers, &outbound_bytes, inventory).await {
                                    break Err(anyhow::anyhow!(
                                        "the Computer MCP inventory could not be queued; closing the channel"
                                    ));
                                }
                            }
                        }
                        Ok(HostFrame::RemoveEmptyBotDir { workspace_dir }) => {
                            // A one-way cleanup notice: the frame carries no
                            // id, and a refused or non-empty folder is left
                            // alone instead of making the channel fail.
                            let workspace = active_workspace_path(&reader_active_workspace);
                            neha_computer::local::remove_empty_bot_dir(&workspace, &workspace_dir);
                        }
                        Ok(HostFrame::McpList {
                            id,
                            server,
                            refresh,
                        }) => {
                            // Computer MCP requests run beside the action
                            // queue: a cold server start must not hold up a
                            // Pong, a Cancel, or a screen frame, and the set
                            // is bounded so a Space cannot grow it forever.
                            if reap_mcp_tasks(&mut mcp_tasks, &reader_mcp) {
                                break Err(anyhow::anyhow!("a Computer MCP request task panicked"));
                            }
                            if mcp_tasks.len() >= MAX_IN_FLIGHT_MCP_TASKS {
                                let refusal = DeviceFrame::McpTools {
                                    id,
                                    server,
                                    tools: None,
                                    error: Some(format!(
                                        "the Computer already has {MAX_IN_FLIGHT_MCP_TASKS} Computer MCP requests in flight; retry when one finishes"
                                    )),
                                };
                                if !try_queue_answer(&answers, &outbound_bytes, refusal) {
                                    break Err(anyhow::anyhow!(
                                        "the Computer MCP refusal could not be queued; closing the channel"
                                    ));
                                }
                            } else {
                                let work = match shared.work.try_start() {
                                    Some(guard) => guard,
                                    None => {
                                        let refusal = DeviceFrame::McpTools {
                                            id,
                                            server,
                                            tools: None,
                                            error: Some(
                                                "this Computer is installing an update; the request was not started".to_owned(),
                                            ),
                                        };
                                        if !try_queue_answer(&answers, &outbound_bytes, refusal) {
                                            break Err(anyhow::anyhow!(
                                                "the Computer MCP refusal could not be queued"
                                            ));
                                        }
                                        continue;
                                    }
                                };
                                let mcp = Arc::clone(&reader_mcp);
                                let answers = answers.clone();
                                let outbound_bytes = Arc::clone(&outbound_bytes);
                                let stop = stop.clone();
                                #[cfg(test)]
                                reader_mcp.record_task_spawned();
                                mcp_tasks.spawn(async move {
                                    let _work = work;
                                    let answer = match mcp
                                        .list_tools_request_with_refresh(id, &server, refresh)
                                        .await
                                    {
                                        Ok(tools) => DeviceFrame::McpTools {
                                            id,
                                            server,
                                            tools: Some(tools),
                                            error: None,
                                        },
                                        Err(error) => DeviceFrame::McpTools {
                                            id,
                                            server,
                                            tools: None,
                                            error: Some(error),
                                        },
                                    };
                                    if !queue_answer(&answers, &outbound_bytes, answer).await {
                                        tracing::warn!(
                                            target: "neha::computer::mcp",
                                            "the Computer MCP tool-list answer could not be queued; closing the channel"
                                        );
                                        stop.send_replace(true);
                                    }
                                });
                            }
                        }
                        Ok(HostFrame::McpCall {
                            id,
                            bot: _,
                            server,
                            tool,
                            arguments,
                        }) => {
                            if reap_mcp_tasks(&mut mcp_tasks, &reader_mcp) {
                                break Err(anyhow::anyhow!("a Computer MCP request task panicked"));
                            }
                            if mcp_tasks.len() >= MAX_IN_FLIGHT_MCP_TASKS {
                                let refusal = DeviceFrame::Failed {
                                    id,
                                    message: format!(
                                        "the Computer already has {MAX_IN_FLIGHT_MCP_TASKS} Computer MCP requests in flight; retry when one finishes"
                                    ),
                                };
                                if !try_queue_answer(&answers, &outbound_bytes, refusal) {
                                    break Err(anyhow::anyhow!(
                                        "the Computer MCP refusal could not be queued; closing the channel"
                                    ));
                                }
                            } else {
                                let work = match shared.work.try_start() {
                                    Some(guard) => guard,
                                    None => {
                                        let refusal = DeviceFrame::Failed {
                                            id,
                                            message: "this Computer is installing an update; the request was not started".to_owned(),
                                        };
                                        if !try_queue_answer(&answers, &outbound_bytes, refusal) {
                                            break Err(anyhow::anyhow!(
                                                "the Computer MCP refusal could not be queued"
                                            ));
                                        }
                                        continue;
                                    }
                                };
                                let mcp = Arc::clone(&reader_mcp);
                                let answers = answers.clone();
                                let outbound_bytes = Arc::clone(&outbound_bytes);
                                let stop = stop.clone();
                                #[cfg(test)]
                                reader_mcp.record_task_spawned();
                                mcp_tasks.spawn(async move {
                                    let _work = work;
                                    let answer = match mcp.call(id, &server, &tool, arguments).await
                                    {
                                        Ok(result) => DeviceFrame::McpResult {
                                            id,
                                            content: result.content,
                                            is_error: result.is_error,
                                        },
                                        Err(message) => DeviceFrame::Failed { id, message },
                                    };
                                    if !queue_answer(&answers, &outbound_bytes, answer).await {
                                        tracing::warn!(
                                            target: "neha::computer::mcp",
                                            "the Computer MCP tool-call answer could not be queued; closing the channel"
                                        );
                                        stop.send_replace(true);
                                    }
                                });
                            }
                        }
                        Ok(frame @ HostFrame::ApplyUpdate { .. }) => {
                            // An update runs beside the action queue: it must
                            // not wait behind a long command, and the Space
                            // keeps its heartbeats while the download runs.
                            let request_id =
                                frame.update_request_id().unwrap_or_default().to_owned();
                            let refuse = |message: &str| {
                                try_queue_answer(
                                    &answers,
                                    &outbound_bytes,
                                    DeviceFrame::UpdateProgress {
                                        request_id,
                                        stage: neha::computer::UpdateStage::Failed,
                                        progress_pct: None,
                                        message: Some(message.to_owned()),
                                    },
                                )
                            };
                            let Some(permit) = update_slot.try_acquire() else {
                                let _ = refuse("an update is already in progress on this Computer");
                                continue;
                            };
                            let computer_home = shared
                                .computer_home
                                .clone()
                                .or_else(|| super::config::config_directory().ok());
                            if let Some(computer_home) = computer_home {
                                let commit = UpdateCommitGate::default();
                                let channel = UpdateChannel {
                                    config: screen_config.clone(),
                                    outbound: Outbound::new(
                                        answers.clone(),
                                        Arc::clone(&outbound_bytes),
                                        reader_flush.clone(),
                                        shared.timings.write_timeout,
                                    ),
                                    stop: stop.subscribe(),
                                    busy: Arc::clone(&reader_busy),
                                    work: Arc::clone(&shared.work),
                                    computer_home,
                                    worker,
                                    space_channel_version: shared.space_channel_version,
                                    permit,
                                    commit: commit.clone(),
                                    mcp: Some(Arc::clone(&reader_mcp)),
                                    desktop_managed: shared.desktop_managed,
                                    desktop_inbound: shared
                                        .desktop_inbound
                                        .as_ref()
                                        .map(tokio::sync::broadcast::Sender::subscribe),
                                    update_capability: None,
                                    desktop_event: None,
                                };
                                update_task = Some((
                                    tokio::spawn(update_task::serve_update(channel, frame)),
                                    commit,
                                ));
                            } else {
                                drop(permit);
                                let _ = refuse(
                                    "the Computer home is not usable; set NEHA_COMPUTER_HOME",
                                );
                            }
                        }
                        Ok(HostFrame::QueryPermissions) if worker => {
                            if let Err(error) = observe(DeviceFrame::Permissions {
                                permissions: vec![],
                                desktop_power: None,
                            }) {
                                break Err(error);
                            }
                        }
                        Ok(HostFrame::QueryPermissions) => {
                            // Coalesce requests. Dropping this reader cancels its driver.
                            let work = match shared.work.try_start() {
                                Some(guard) => guard,
                                None => {
                                    if let Err(error) = observe(DeviceFrame::Permissions {
                                        permissions: vec![],
                                        desktop_power,
                                    }) {
                                        break Err(error);
                                    }
                                    continue;
                                }
                            };
                            let permissions_apps = Arc::clone(&local_apps);
                            probe.get_or_insert_with(|| {
                                Box::pin(permission_probe(work, permissions_apps))
                            });
                        }
                        // A screen frame asks for a connection of its own,
                        // so it is answered here rather than executed.
                        Ok(HostFrame::ScreenOpen { session, bot }) => {
                            if wait_for_geometry(&mut geometry_applied, &geometry_requested)
                                .await
                                .is_err()
                            {
                                break Err(ChannelStopped.into());
                            }
                            let work = match shared.work.try_start() {
                                Some(guard) => guard,
                                None => {
                                    if let Err(error) = observe(DeviceFrame::ScreenFailed {
                                        session,
                                        reason: "this Computer is installing an update; the screen was not opened".to_owned(),
                                    }) {
                                        break Err(error);
                                    }
                                    continue;
                                }
                            };
                            open_screen(
                                FrameContext {
                                    config: &screen_config,
                                    hidden: &screen_hidden,
                                    denied: &screen_denied,
                                    runtimes: &screen_runtimes,
                                    active_workspace: &reader_active_workspace,
                                    workspace_history: &reader_workspace_history,
                                    current: &screen_current,
                                    desktops: &desktops,
                                    local_apps: &local_apps,
                                    screens: &screens,
                                    controls: &controls,
                                    activities: &activities,
                                    desktop_starts: &desktop_starts,
                                    draining: &draining,
                                    stop: None,
                                    worker,
                                },
                                &screens,
                                &draining,
                                &answers,
                                &outbound_bytes,
                                &stop.subscribe(),
                                session,
                                bot,
                                Some(work),
                            );
                        }
                        Ok(HostFrame::ScreenClose { session }) => {
                            // The viewer left: whatever its own keys and
                            // buttons still hold down goes up before the
                            // desktop outlives it in the grace. Another
                            // session's held input is not this viewer's to
                            // release.
                            let released = viewer_departed(&desktops, &controls, &session);
                            close_screen(&screens, &session);
                            if let Err(reason) = released {
                                break Err(anyhow::anyhow!(reason));
                            }
                        }
                        Ok(HostFrame::ScreenGeometry { geometry }) if worker => {
                            // Sizing runs on the serial control worker, in
                            // order with every earlier control frame; the
                            // geometry barrier below keeps the action worker
                            // and screen opens behind it. A failure cannot be
                            // restated on this channel, so the control worker
                            // ends it and the Space restates the recorded size
                            // before any action reaches the next desktop.
                            let sequence = geometry_requested.fetch_add(1, Ordering::SeqCst) + 1;
                            if control_tx
                                .send(ControlRequest::ScreenGeometry { geometry, sequence })
                                .await
                                .is_err()
                            {
                                break Err(ChannelStopped.into());
                            }
                        }
                        Ok(HostFrame::ScreenGeometry { .. }) => {}
                        Ok(HostFrame::SetScreenGeometry { id, geometry }) if worker => {
                            // The Space records the setting only after this
                            // acknowledgement, so the control worker sends it
                            // once the resize has finished, with the refusal
                            // when one running desktop could not move.
                            let sequence = geometry_requested.fetch_add(1, Ordering::SeqCst) + 1;
                            if control_tx
                                .send(ControlRequest::SetScreenGeometry {
                                    id,
                                    geometry,
                                    sequence,
                                })
                                .await
                                .is_err()
                            {
                                break Err(ChannelStopped.into());
                            }
                        }
                        Ok(HostFrame::SetScreenGeometry { id, .. }) => {
                            // Only a Hosted Worker owns Bot desktops; a Local
                            // Computer cannot change its host's display.
                            let error = Some(
                                "only a Hosted Computer has Bot desktops to resize".to_owned(),
                            );
                            if !queue_answer(
                                &answers,
                                &outbound_bytes,
                                DeviceFrame::ScreenGeometryApplied { id, error },
                            )
                            .await
                            {
                                break Err(anyhow::anyhow!(
                                    "the screen size answer could not be queued"
                                ));
                            }
                        }
                        Ok(HostFrame::SetWorkspace { id, workspace }) => {
                            // The working-directory change is answered before
                            // the action queue: it must not wait behind a long
                            // shell command, and the Space records the new
                            // directory only after this acknowledgement.
                            if control_tx
                                .send(ControlRequest::SetWorkspace { id, workspace })
                                .await
                                .is_err()
                            {
                                break Err(ChannelStopped.into());
                            }
                        }
                        Ok(HostFrame::SetMaxBackgroundProcesses { id, limit }) => {
                            if control_tx
                                .send(ControlRequest::SetMaxBackgroundProcesses { id, limit })
                                .await
                                .is_err()
                            {
                                break Err(ChannelStopped.into());
                            }
                        }
                        // Control reaches the reader, not the action
                        // queue: a User's click must not wait behind a
                        // long command the Bot is running. A frame that is
                        // not control still runs in the worker.
                        Ok(HostFrame::ControlMode { .. } | HostFrame::Control { .. })
                            if !worker && !local_control => {}
                        Ok(HostFrame::ControlMode {
                            session,
                            bot,
                            controlled,
                            held,
                            generation,
                        }) => {
                            if let Err(reason) = apply_control_mode(
                                &desktops, &controls, &session, &bot, controlled, held, generation,
                            ) {
                                break Err(anyhow::anyhow!(reason));
                            }
                            if controlled {
                                // A viewer taking control must not inherit
                                // a held key or button from the Bot.
                                request_held_input_release(
                                    &mut releases,
                                    &mut release_pending,
                                    &local_apps,
                                );
                            }
                        }
                        Ok(HostFrame::Control {
                            session,
                            bot,
                            event,
                        }) => {
                            // Injection runs on the channel's blocking
                            // worker. The reader only queues the event, so
                            // a long submission or a portal wait never
                            // holds a Ping, Cancel, ControlMode, or screen
                            // close behind it. A full queue refuses this
                            // one event without ending the session.
                            if let Err(reason) =
                                submit_control_event(&controls, &session, &bot, event)
                            {
                                tracing::debug!(%reason, "Local input unsupported");
                                if let Err(error) =
                                    observe(DeviceFrame::ControlRejected { session, reason })
                                {
                                    break Err(error);
                                }
                            }
                        }
                        // A managed session outlives its frame: every
                        // process frame gets a task of its own, so a wait
                        // for output never holds an action behind it.
                        Ok(
                            frame @ (HostFrame::ProcessStart { .. }
                            | HostFrame::ProcessRead { .. }
                            | HostFrame::ProcessPeek { .. }
                            | HostFrame::ProcessWrite { .. }
                            | HostFrame::ProcessStop { .. }
                            | HostFrame::ProcessList { .. }
                            | HostFrame::CodingTranscriptSlice { .. }
                            | HostFrame::ProcessStopScope { .. }
                            | HostFrame::ProcessStopRun { .. }),
                        ) => {
                            let work = if matches!(
                                &frame,
                                HostFrame::ProcessStop { .. }
                                    | HostFrame::ProcessStopRun { .. }
                                    | HostFrame::ProcessStopScope { .. }
                            ) {
                                None
                            } else {
                                match shared.work.try_start() {
                                    Some(guard) => Some(guard),
                                    None => {
                                        if let Some(id) = frame.request_id() {
                                            let refusal = DeviceFrame::Failed {
                                                id,
                                                message: "this Computer is installing an update; the request was not started".to_owned(),
                                            };
                                            if !try_queue_answer(&answers, &outbound_bytes, refusal)
                                            {
                                                break Err(anyhow::anyhow!(
                                                    "the process refusal could not be queued"
                                                ));
                                            }
                                        }
                                        continue;
                                    }
                                }
                            };
                            if !super::process::spawn_counted(
                                super::process::ProcessContext {
                                    active_workspace: Arc::clone(&reader_active_workspace),
                                    workspace_history: Arc::clone(&reader_workspace_history),
                                    hidden: screen_hidden.clone(),
                                    denied: screen_denied.clone(),
                                    runtimes: Arc::clone(&screen_runtimes),
                                    worker,
                                    processes: Arc::clone(&process_manager),
                                    answers: answers.clone(),
                                    outbound_bytes: Arc::clone(&outbound_bytes),
                                    stop: stop.clone(),
                                    cancels: Arc::clone(&cancels),
                                    tasks: Arc::clone(&reader_process_tasks),
                                },
                                frame,
                                work,
                            ) {
                                break Err(anyhow::anyhow!(
                                    "the process failure answer could not be queued; closing the channel"
                                ));
                            }
                        }
                        Ok(frame) => {
                            // The action worker and screen opens must not
                            // start before the geometry change the Space sent
                            // on reconnect has been applied.
                            if wait_for_geometry(&mut geometry_applied, &geometry_requested)
                                .await
                                .is_err()
                            {
                                break Err(ChannelStopped.into());
                            }
                            let size = text.len();
                            if !within_byte_budget(&inbound_bytes, INBOUND_QUEUE_BYTES, size) {
                                break Err(anyhow::anyhow!(
                                    "the Space is sending more than this Computer can run"
                                ));
                            }
                            if frames.try_send((frame, size)).is_err() {
                                release_bytes(&inbound_bytes, size);
                                break Err(anyhow::anyhow!(
                                    "the Space is sending frames faster than this Computer runs them"
                                ));
                            }
                        }
                        Err(_) => {
                            break Err(anyhow::anyhow!(
                                "the Space sent a frame this daemon does not understand"
                            ));
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    break Err(anyhow::anyhow!("the Space closed the channel"));
                }
                Some(Ok(Message::Binary(_))) => {
                    break Err(anyhow::anyhow!("the Space sent a binary frame"));
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Err(error)) => {
                    // A reset without a close frame means the Space left;
                    // either way this channel is over.
                    break Err(anyhow::anyhow!("the Space closed the channel: {error}"));
                }
            }
        };
        // Tell the worker to stop. The worker owns the running child, so
        // it stops the action and finishes the whole process tree before
        // the execute future and its pid are released; the reader must not
        // reach into another task's child.
        //
        // Computer MCP requests are this channel's own tasks: abort and
        // join every one before the reader returns, so no task or server
        // child outlives the connection. Their guards kill the process
        // groups as they drop; `mcp.shutdown` below is the final sweep.
        mcp_tasks.abort_all();
        while mcp_tasks.join_next().await.is_some() {
            #[cfg(test)]
            reader_mcp.record_task_reaped();
        }
        // The channel is over, so an update in flight has no Space to report
        // to; its staged files go with the task. If `serve_update` already won
        // `try_commit()`, wait for `install()` -> `mcp.shutdown()` -> `exec`
        // instead of aborting mid-commit.
        if let Some((task, commit)) = update_task.take() {
            if commit.try_abort() {
                task.abort();
            }
            let _ = task.await;
        }
        // A native-input release in flight is aborted and joined here, well
        // before the channel shuts the native helper connections down.
        releases.abort_all();
        while releases.join_next().await.is_some() {}
        stop.send_replace(true);

        result
    })
}

/// Starts the serial action worker that runs queued frames one at a time.
fn spawn_action_worker(
    shared: Arc<ChannelShared>,
    answers: mpsc::Sender<(String, usize)>,
    mut incoming: mpsc::Receiver<(HostFrame, usize)>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        enum FrameOutcome {
            Stopped,
            Cancelled,
            // A greeting frame is large; boxing keeps the outcome small
            // now that `Hello` carries its optional managed Python path.
            Finished(Box<DeviceFrame>),
        }

        let mut stopped = shared.stop.subscribe();
        let mut permission_refreshes = tokio::task::JoinSet::new();
        loop {
            if *stopped.borrow() {
                break;
            }
            tokio::select! {
                biased;
                _ = stopped.changed() => break,
                joined = permission_refreshes.join_next(), if !permission_refreshes.is_empty() => {
                    if matches!(joined, Some(Err(error)) if error.is_panic()) {
                        shared.stop.send_replace(true);
                        break;
                    }
                    continue;
                }
                frame = incoming.recv() => {
                    let Some((frame, size)) = frame else { break; };
                    let req_id = frame.request_id();
                    if req_id.is_some_and(|id| shared.cancels.take(id)) {
                        release_bytes(&shared.inbound_bytes, size);
                        continue;
                    }
                    let _work = match shared.work.try_start() {
                        Some(guard) => guard,
                        None => {
                            release_bytes(&shared.inbound_bytes, size);
                            if !queue_answer(
                                &answers,
                                &shared.outbound_bytes,
                                update_busy_refusal(&frame),
                            )
                            .await
                            {
                                shared.stop.send_replace(true);
                                break;
                            }
                            continue;
                        }
                    };
                    // The reader handles screen open and close frames before
                    // work enters the queue.
                    let permission_request = matches!(&frame, HostFrame::PermissionRequest { .. });
                    let stop_rx = shared.stop.subscribe();
                    let outcome = {
                        let executing = execute_frame(
                            FrameContext {
                                config: &shared.config,
                                hidden: &shared.hidden,
                                denied: &shared.denied,
                                runtimes: &shared.runtimes,
                                active_workspace: &shared.active_workspace,
                                workspace_history: &shared.workspace_history,
                                current: &shared.current,
                                desktops: &shared.desktops,
                                local_apps: &shared.local_apps,
                                screens: &shared.screens,
                                controls: &shared.controls,
                                activities: &shared.activities,
                                desktop_starts: &shared.desktop_starts,
                                draining: &shared.draining,
                                stop: Some(&stop_rx),
                                worker: shared.worker,
                            },
                            frame,
                        );
                        tokio::pin!(executing);
                        // This task owns the child process the frame may start.
                        // When the channel goes away or the Space cancels this
                        // id, it stops that child and ends its whole process
                        // tree before the execute future and its pid are
                        // released; no other task touches the child, so the
                        // cleanup happens exactly once. A future that never
                        // started owns no child and is just dropped.
                        let outcome = tokio::select! {
                            biased;
                            _ = stopped.changed() => {
                                if let Ok(mut current) = shared.current.lock()
                                    && let Some(runtime) = current.take()
                                {
                                    runtime.cancel_in_flight();
                                }
                                FrameOutcome::Stopped
                            }
                            _ = shared.cancels.wait_for(req_id) => {
                                if let Ok(mut current) = shared.current.lock()
                                    && let Some(runtime) = current.take()
                                {
                                    runtime.cancel_in_flight();
                                }
                                FrameOutcome::Cancelled
                            }
                            answer = &mut executing => {
                                FrameOutcome::Finished(Box::new(answer))
                            }
                        };
                        outcome
                    };
                    release_bytes(&shared.inbound_bytes, size);
                    let answer = match outcome {
                        FrameOutcome::Stopped => break,
                        FrameOutcome::Cancelled => continue,
                        FrameOutcome::Finished(answer) => *answer,
                    };
                    let refresh_permissions =
                        permission_refresh_due(permission_request, shared.worker, &answer);
                    if !queue_answer(&answers, &shared.outbound_bytes, answer).await {
                        shared.stop.send_replace(true);
                        break;
                    }
                    if refresh_permissions {
                        let local_apps = Arc::clone(&shared.local_apps);
                        spawn_permission_refresh(
                            &mut permission_refreshes,
                            answers.clone(),
                            Arc::clone(&shared.outbound_bytes),
                            shared.stop.subscribe(),
                            move || {
                                let local_apps = Arc::clone(&local_apps);
                                async move { local_apps.permissions().await }
                            },
                        );
                    }
                }
            }
        }
        permission_refreshes.abort_all();
        while permission_refreshes.join_next().await.is_some() {}
        shared.stop.send_replace(true);
    })
}

/// The re-probes after a Local permission request succeeded: a User who
/// grants the permission in macOS System Settings (including Touch ID or
/// password prompts) sees the Computer update promptly without waiting for the
/// next heartbeat. Stops early once every reported permission is granted.
const PERMISSION_REPROBE_OFFSETS: [Duration; 11] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(6),
    Duration::from_secs(8),
    Duration::from_secs(10),
    Duration::from_secs(12),
    Duration::from_secs(15),
    Duration::from_secs(18),
    Duration::from_secs(22),
    Duration::from_secs(26),
    Duration::from_secs(30),
];

/// How long one permission probe may take before its result is ignored.
const PERMISSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether a finished frame should publish fresh permissions after its answer.
///
/// Only a successful Local permission request does: a Hosted Worker has no
/// Local permission guide, and a failed request leaves the Space's view alone.
fn permission_refresh_due(is_permission_request: bool, worker: bool, answer: &DeviceFrame) -> bool {
    !worker
        && is_permission_request
        && matches!(
            answer,
            DeviceFrame::Result {
                status: ActionStatus::Succeeded,
                ..
            }
        )
}

/// Schedules the permission push and short re-probe window beside the serial
/// action worker, so a slow probe never holds the next frame.
fn spawn_permission_refresh<F, Fut>(
    tasks: &mut tokio::task::JoinSet<()>,
    answers: mpsc::Sender<(String, usize)>,
    outbound: Arc<AtomicUsize>,
    mut stop: watch::Receiver<bool>,
    probe: F,
) where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Vec<PlatformPermission>> + Send + 'static,
{
    tasks.spawn(async move {
        push_permission_refresh(
            &answers,
            &outbound,
            &mut stop,
            probe,
            &PERMISSION_REPROBE_OFFSETS,
        )
        .await;
    });
}

/// Publishes the current permission snapshot after a successful Local
/// permission request, then re-probes a few times in a short window.
///
/// The request's Result is already queued; a probe that fails or takes too
/// long is ignored and never changes it. A re-probe is only published when
/// the permissions differ from the last snapshot this task pushed.
async fn push_permission_refresh<F, Fut>(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    stop: &mut watch::Receiver<bool>,
    probe: F,
    offsets: &[Duration],
) where
    F: Fn() -> Fut,
    Fut: Future<Output = Vec<PlatformPermission>>,
{
    let started = tokio::time::Instant::now();
    let initial = probe_permissions(&probe, stop).await;
    if *stop.borrow() {
        return;
    }
    let mut last = None;
    let all_granted = |permissions: &[PlatformPermission]| {
        !permissions.is_empty()
            && permissions
                .iter()
                .all(|permission| permission.state == "granted")
    };
    if let Some(permissions) = initial {
        let frame = DeviceFrame::Permissions {
            permissions: permissions.clone(),
            desktop_power: None,
        };
        if !queue_answer(answers, outbound, frame).await {
            return;
        }
        if all_granted(&permissions) {
            return;
        }
        last = Some(permissions);
    }
    for offset in offsets {
        if *stop.borrow() {
            return;
        }
        let deadline = started + *offset;
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            () = tokio::time::sleep_until(deadline) => {}
        }
        let Some(permissions) = probe_permissions(&probe, stop).await else {
            if *stop.borrow() {
                return;
            }
            continue;
        };
        if last.as_ref() == Some(&permissions) {
            continue;
        }
        let frame = DeviceFrame::Permissions {
            permissions: permissions.clone(),
            desktop_power: None,
        };
        if !queue_answer(answers, outbound, frame).await {
            return;
        }
        if all_granted(&permissions) {
            return;
        }
        last = Some(permissions);
    }
}

/// Runs one permission probe, ignoring a timeout or a channel that stopped.
async fn probe_permissions<F, Fut>(
    probe: &F,
    stop: &mut watch::Receiver<bool>,
) -> Option<Vec<PlatformPermission>>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Vec<PlatformPermission>>,
{
    if *stop.borrow() {
        return None;
    }
    tokio::select! {
        biased;
        _ = stop.changed() => None,
        permissions = tokio::time::timeout(PERMISSION_PROBE_TIMEOUT, probe()) => permissions.ok(),
    }
}

/// The answer a request gets when an update owns the daemon's work gate.
fn update_busy_refusal(frame: &HostFrame) -> DeviceFrame {
    const MESSAGE: &str = "this Computer is installing an update; the request was not started";
    match frame {
        HostFrame::Action { id, .. } => DeviceFrame::Result {
            id: *id,
            status: ActionStatus::Failed,
            output: ToolOutput::full(MESSAGE),
            picture: None,
            ui_preview: None,
        },
        _ => frame
            .request_id()
            .map_or(DeviceFrame::Pong, |id| DeviceFrame::Failed {
                id,
                message: MESSAGE.to_owned(),
            }),
    }
}

/// Waits until every geometry change the reader handed the control worker has
/// been applied.
///
/// The Space restates a Hosted screen's recorded size on reconnect before it
/// sends actions; the action worker and screen opens must not start a desktop
/// at the old size while that resize is still queued on the control worker.
async fn wait_for_geometry(
    applied: &mut watch::Receiver<u64>,
    requested: &AtomicU64,
) -> Result<(), ()> {
    let target = requested.load(Ordering::SeqCst);
    loop {
        if *applied.borrow_and_update() >= target {
            return Ok(());
        }
        if applied.changed().await.is_err() {
            return Err(());
        }
    }
}

/// Reaps every finished Computer MCP task, returning whether one panicked.
fn reap_mcp_tasks(tasks: &mut tokio::task::JoinSet<()>, mcp: &McpHost) -> bool {
    let _ = mcp;
    while let Some(joined) = tasks.try_join_next() {
        #[cfg(test)]
        mcp.record_task_reaped();
        if matches!(joined, Err(error) if error.is_panic()) {
            return true;
        }
    }
    false
}

/// Queues one answer without waiting for room.
///
/// Returns false when the answer queue or its byte budget refuses the frame,
/// so the caller ends the channel instead of letting the Space wait forever.
fn try_queue_answer(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    answer: DeviceFrame,
) -> bool {
    let Ok(text) = serde_json::to_string(&answer) else {
        return false;
    };
    let size = text.len();
    if !within_byte_budget(outbound, OUTBOUND_QUEUE_BYTES, size) {
        return false;
    }
    if answers.try_send((text, size)).is_ok() {
        return true;
    }
    release_bytes(outbound, size);
    false
}

/// Starts one release of the native helper's held inputs unless one is already
/// running; a request that arrives meanwhile is re-issued when it ends.
fn request_held_input_release(
    releases: &mut tokio::task::JoinSet<()>,
    pending: &mut bool,
    local_apps: &Arc<LocalApps>,
) {
    if releases.is_empty() {
        spawn_held_input_release(releases, local_apps);
    } else {
        *pending = true;
    }
}

/// Spawns one task that releases every held native key and button.
fn spawn_held_input_release(releases: &mut tokio::task::JoinSet<()>, local_apps: &Arc<LocalApps>) {
    let local_apps = Arc::clone(local_apps);
    releases.spawn(async move {
        if let Err(error) = local_apps.release_held_inputs().await {
            tracing::warn!(
                target: "neha::computer::dsh_cua",
                error = %error,
                "releasing held native inputs failed"
            );
        }
    });
}

async fn finish_channel_task<T>(
    task: &mut tokio::task::JoinHandle<T>,
) -> Result<T, tokio::task::JoinError> {
    match tokio::time::timeout(CANCEL_GRACE, &mut *task).await {
        Ok(joined) => joined,
        Err(_) => {
            task.abort();
            task.await
        }
    }
}

fn joined_reader_result(
    result: Result<Result<(), anyhow::Error>, tokio::task::JoinError>,
) -> Result<(), anyhow::Error> {
    match result {
        Ok(result) => result,
        Err(error) => Err(channel_join_error(error)),
    }
}

fn joined_control_result(
    result: Result<Result<(), anyhow::Error>, tokio::task::JoinError>,
) -> (Result<(), anyhow::Error>, bool) {
    match result {
        Ok(result) => (result, false),
        Err(error) if error.is_panic() => (Err(channel_join_error(error)), true),
        // Teardown aborts a slow control operation after `CANCEL_GRACE`; do not
        // let that synthetic abort overwrite a clean daemon stop (`ChannelStopped`).
        Err(error) if error.is_cancelled() => (Ok(()), false),
        Err(error) => (Err(channel_join_error(error)), false),
    }
}

fn channel_join_error(error: tokio::task::JoinError) -> anyhow::Error {
    if error.is_panic() {
        ChannelPanic.into()
    } else {
        anyhow::anyhow!("the channel task failed: {error}")
    }
}

/// Turns one Hosted resize result into its acknowledgement and whether the
/// channel must restart before it serves another action.
///
/// A failed resize is acknowledged with its refusal, then the channel closes:
/// the Space records nothing and the reconnect restates the recorded size
/// before any action reaches the new desktop.
fn screen_geometry_answer(
    id: u64,
    result: std::result::Result<(), crate::screen::ScreenError>,
) -> (DeviceFrame, bool) {
    match result {
        Ok(()) => (
            DeviceFrame::ScreenGeometryApplied { id, error: None },
            false,
        ),
        Err(error) => {
            tracing::warn!(
                target: "neha::computer",
                event = "computer.screen.geometry_failed",
                %error,
                "a desktop could not change size"
            );
            (
                DeviceFrame::ScreenGeometryApplied {
                    id,
                    error: Some(error.to_string()),
                },
                true,
            )
        }
    }
}

/// Returns the Workspace this Computer currently serves.
fn active_workspace_path(active_workspace: &RwLock<PathBuf>) -> PathBuf {
    active_workspace
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

/// Resolves the Workspace one request names, or the active one when absent.
///
/// A Run pins the working directory it started in on its frames. That
/// directory is checked like a workspace change, but serving it never
/// replaces the Computer's active directory or touches the saved pairing.
pub(super) fn request_workspace(
    requested: Option<&str>,
    active_workspace: &Arc<RwLock<PathBuf>>,
    workspace_history: &Arc<Mutex<HashSet<PathBuf>>>,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    worker: bool,
) -> Result<PathBuf, String> {
    let active = active_workspace_path(active_workspace);
    let Some(requested) = requested.filter(|workspace| !workspace.is_empty()) else {
        return Ok(active);
    };
    let style = workspace_path_style(&active);
    let normalized = normalize_recorded_workspace_for(requested, style)
        .map_err(|error| format!("the working directory {}", error.reason()))?;
    let candidate = PathBuf::from(normalized);
    if same_workspace_path(&candidate, &active, style) {
        return Ok(active);
    }
    if worker {
        return Err("a Hosted Computer's workspace cannot be changed".to_owned());
    }
    refuse_protected_workspace(&resolved_path(&candidate), hidden, denied, style)?;
    let known = {
        let history = workspace_history
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        history
            .iter()
            .any(|root| same_workspace_path(&candidate, root, style))
    };
    if !known {
        return Err(format!(
            "the requested working directory {} is not this Computer's active or previous working directory",
            candidate.display()
        ));
    }
    neha_computer::local::workspace_is_reachable(&candidate)?;
    Ok(candidate)
}

/// Returns the path style a Computer's working directory speaks.
///
/// A Local Computer uses the style its current Workspace is written in: a
/// drive-letter or UNC path is Windows, everything else is POSIX. That keeps
/// the greeting's `path_style` and the change check on the same rule.
fn workspace_path_style(workspace: &Path) -> PathStyle {
    let text = workspace.to_string_lossy();
    let bytes = text.as_bytes();
    let drive_letter = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive_letter || text.starts_with("\\\\") {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    }
}

/// Resolves a path through the symlinks of its longest existing prefix.
///
/// A path that does not exist yet compares as if its missing tail stayed where
/// it was named, so a containment check runs before the directory is created.
fn resolved_path(path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
    };
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(existing) {
            let mut resolved = resolved;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        let Some(name) = existing.file_name() else {
            return path;
        };
        missing.push(name.to_owned());
        match existing.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
            _ => return path,
        }
    }
}

/// Folds a resolved Windows path into the spelling its comparison uses.
fn windows_comparison_text(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text
        .strip_prefix("\\\\?\\UNC\\")
        .map(|rest| format!("\\\\{rest}"))
        .or_else(|| text.strip_prefix("\\\\?\\").map(ToOwned::to_owned))
        .unwrap_or_else(|| text.into_owned());
    neha::folder::lexical_for(&text, PathStyle::Windows)
}

/// Returns whether two Workspace paths name the same directory in one style.
fn same_workspace_path(left: &Path, right: &Path, style: PathStyle) -> bool {
    match style {
        PathStyle::Posix => neha::folder::paths_equal(
            &left.to_string_lossy(),
            &right.to_string_lossy(),
            PathStyle::Posix,
        ),
        PathStyle::Windows => {
            let left = windows_comparison_text(left);
            let right = windows_comparison_text(right);
            neha::folder::paths_equal(&left, &right, PathStyle::Windows)
        }
    }
}

/// Returns whether two paths are the same or one contains the other.
///
/// The result is `(same, left inside right, right inside left)`.
fn path_relation(left: &Path, right: &Path, style: PathStyle) -> (bool, bool, bool) {
    match style {
        PathStyle::Posix => (
            left == right,
            left.starts_with(right),
            right.starts_with(left),
        ),
        PathStyle::Windows => {
            let left = windows_comparison_text(left);
            let right = windows_comparison_text(right);
            (
                neha::folder::paths_equal(&left, &right, style),
                neha::folder::path_is_within(&left, &right, style),
                neha::folder::path_is_within(&right, &left, style),
            )
        }
    }
}

/// Refuses a working directory that overlaps the Computer's own roots.
fn refuse_protected_workspace(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    style: PathStyle,
) -> Result<(), String> {
    for (label, roots) in [
        ("configuration directory", hidden),
        ("protected path", denied),
    ] {
        for root in roots {
            let root = resolved_path(root);
            let (same, workspace_inside, root_inside) = path_relation(workspace, &root, style);
            if same {
                return Err(format!(
                    "the working directory {} is the Computer's {label} {}; choose another working directory",
                    workspace.display(),
                    root.display()
                ));
            }
            if workspace_inside {
                return Err(format!(
                    "the working directory {} is inside the Computer's {label} {}; choose another working directory outside it",
                    workspace.display(),
                    root.display()
                ));
            }
            if root_inside {
                return Err(format!(
                    "the working directory {} contains the Computer's {label} {}; choose a working directory that does not contain it",
                    workspace.display(),
                    root.display()
                ));
            }
        }
    }
    Ok(())
}

/// Answers one background-process limit change request.
///
/// The new value is validated, persisted, and applied in that order: a failed
/// save leaves the running limit untouched, and a successful change takes
/// effect without stopping any process already running.
fn set_max_background_processes_answer(
    id: u64,
    limit: usize,
    worker: bool,
    pinned: bool,
    processes: &crate::ProcessManager,
    workspace_store: Option<&WorkspaceStore>,
) -> DeviceFrame {
    let refuse = |message: String| DeviceFrame::MaxBackgroundProcessesUpdated {
        id,
        limit: None,
        error: Some(message),
    };
    if worker {
        return refuse("a Hosted Computer's background process limit cannot be changed".to_owned());
    }
    if pinned {
        return refuse(
            "this Computer's background process limit is pinned by its launch option or NEHA_MAX_BACKGROUND_PROCESSES"
                .to_owned(),
        );
    }
    if !(MIN_MAX_BACKGROUND_PROCESSES..=MAX_MAX_BACKGROUND_PROCESSES).contains(&limit) {
        return refuse(format!(
            "the background process limit must be between {MIN_MAX_BACKGROUND_PROCESSES} and {MAX_MAX_BACKGROUND_PROCESSES}"
        ));
    }
    let Some(store) = workspace_store else {
        return refuse("this Computer has no saved pairing to update".to_owned());
    };
    if let Err(message) = store.persist_max_background_processes(limit) {
        return refuse(message);
    }
    processes.set_max_background_per_computer(limit);
    DeviceFrame::MaxBackgroundProcessesUpdated {
        id,
        limit: Some(limit),
        error: None,
    }
}

/// Answers one working-directory change on a Local Computer.
///
/// Every check runs before the active directory changes, so a refusal leaves
/// the Computer serving its previous Workspace. On success the active
/// directory is updated, the idle runtime cache is cleared, and only later
/// Runs open the new directory; a Run already holding a runtime keeps it.
#[allow(clippy::too_many_arguments)]
fn set_workspace_answer(
    id: u64,
    requested: &str,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    worker: bool,
    active_workspace: &Arc<RwLock<PathBuf>>,
    workspace_history: &Arc<Mutex<HashSet<PathBuf>>>,
    runtimes: &Runtimes,
    workspace_store: Option<&WorkspaceStore>,
) -> DeviceFrame {
    fn refuse(id: u64, message: impl Into<String>) -> DeviceFrame {
        DeviceFrame::WorkspaceUpdated {
            id,
            workspace: None,
            error: Some(message.into()),
        }
    }

    if worker {
        return refuse(id, "a Hosted Computer's workspace cannot be changed");
    }
    let Some(store) = workspace_store else {
        return refuse(id, "this Computer has no saved pairing to update");
    };
    let style = workspace_path_style(&active_workspace_path(active_workspace));
    let normalized = match normalize_workspace_for(requested, style) {
        Ok(path) => path,
        Err(error) => return refuse(id, format!("the working directory {}", error.reason())),
    };
    let candidate = PathBuf::from(&normalized);
    if let Err(message) =
        refuse_protected_workspace(&resolved_path(&candidate), hidden, denied, style)
    {
        return refuse(id, message);
    }
    if let Err(message) = neha_computer::local::workspace_is_reachable(&candidate) {
        return refuse(id, message);
    }
    if let Err(message) = store.check(&candidate) {
        return refuse(id, message);
    }
    if let Err(error) = std::fs::create_dir_all(&candidate) {
        return refuse(
            id,
            format!(
                "cannot create the working directory {}: {error}",
                candidate.display()
            ),
        );
    }
    match std::fs::metadata(&candidate) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return refuse(
                id,
                format!(
                    "working directory {} is not a directory; choose another working directory in Settings",
                    candidate.display()
                ),
            );
        }
        Err(error) => {
            return refuse(
                id,
                format!(
                    "cannot open the working directory {}: {error}",
                    candidate.display()
                ),
            );
        }
    }
    let canonical = match std::fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(error) => {
            return refuse(
                id,
                format!(
                    "cannot resolve the working directory {}: {error}",
                    candidate.display()
                ),
            );
        }
    };
    if let Err(message) = refuse_protected_workspace(&canonical, hidden, denied, style) {
        return refuse(id, message);
    }
    if let Err(message) = neha_computer::local::workspace_is_writable(&canonical) {
        return refuse(id, message);
    }
    // Windows canonicalization spells a drive path with a verbatim prefix.
    // The owner's record, the greeting, and the next Settings edit use the
    // ordinary drive-letter spelling of the same directory.
    let canonical = neha_computer::local::normalize_dos_path(&canonical);

    // Hold the active directory's lock across the store call: the owner either
    // sees the whole change or it did not happen, and no other task can read a
    // half-updated directory while it persists.
    let mut slot = active_workspace
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let previous = slot.clone();
    let stored = match store.persist(&canonical) {
        Ok(path) => path,
        Err(message) => return refuse(id, message),
    };
    workspace_history
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(previous);
    *slot = stored.clone();
    drop(slot);
    runtimes
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
    DeviceFrame::WorkspaceUpdated {
        id,
        workspace: Some(stored.to_string_lossy().into_owned()),
        error: None,
    }
}

/// The failure an action reports when its picture cannot be queued.
const PICTURE_NOT_SENT: &str = "the action failed: the picture could not be sent to the Space";

/// Why one frame could not be queued toward the Space.
enum QueueError {
    /// The frame does not fit the answer queue's byte budget.
    TooLarge,
    /// The answer queue is gone or the frame cannot be written.
    Broken,
}

/// Serializes one frame and queues it toward the Space.
///
/// The answer queue is bounded: a Space that stopped reading cannot make the
/// worker buffer output forever.
async fn queue_frame(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    frame: &DeviceFrame,
) -> Result<(), QueueError> {
    let Ok(text) = serde_json::to_string(frame) else {
        return Err(QueueError::Broken);
    };
    let size = text.len();
    if !within_byte_budget(outbound, OUTBOUND_QUEUE_BYTES, size) {
        return Err(QueueError::TooLarge);
    }
    if answers.send((text, size)).await.is_err() {
        return Err(QueueError::Broken);
    }

    Ok(())
}

/// Queues one answer for the Space, never letting a lost picture look like a
/// success.
///
/// A picture travels inside its result, so a result that carries one can be too
/// large for the answer queue's budget. The picture is then dropped and the
/// Space receives a failed result that says the picture could not be sent. Any
/// other frame that does not fit means the channel is broken. Returns false when
/// the channel must stop.
async fn queue_answer(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    answer: DeviceFrame,
) -> bool {
    match queue_frame(answers, outbound, &answer).await {
        Ok(()) => true,
        Err(QueueError::Broken) => false,
        Err(QueueError::TooLarge) => {
            let failed = match answer {
                DeviceFrame::Result {
                    id,
                    picture: Some(_),
                    ..
                } => DeviceFrame::Result {
                    id,
                    status: ActionStatus::Failed,
                    output: ToolOutput::full(PICTURE_NOT_SENT),
                    picture: None,
                    ui_preview: None,
                },
                DeviceFrame::DocumentResult { id, pictures, .. } if !pictures.is_empty() => {
                    DeviceFrame::DocumentResult {
                        id,
                        status: ActionStatus::Failed,
                        output: ToolOutput::full(PICTURE_NOT_SENT),
                        pictures: Vec::new(),
                    }
                }
                _ => return false,
            };
            queue_frame(answers, outbound, &failed).await.is_ok()
        }
    }
}

/// Asks the writer to send and flush every frame already queued, waiting a
/// bounded time for it.
///
/// Used before a channel closes behind a refusal the Space is waiting for, so
/// the Space reads the reason instead of a dropped connection.
pub(super) async fn flush_answers(
    flush: &mpsc::UnboundedSender<tokio::sync::oneshot::Sender<()>>,
    write_timeout: Duration,
) -> bool {
    let (ack, wait) = tokio::sync::oneshot::channel();
    if flush.send(ack).is_err() {
        return false;
    }
    matches!(tokio::time::timeout(write_timeout, wait).await, Ok(Ok(())))
}

/// Counts `size` unprocessed bytes in one direction, returning false when the
/// queue's byte budget would be exceeded.
pub(super) fn within_byte_budget(counted: &AtomicUsize, budget: usize, size: usize) -> bool {
    let held = counted.fetch_add(size, Ordering::SeqCst) + size;
    if held > budget {
        counted.fetch_sub(size, Ordering::SeqCst);
        return false;
    }

    true
}

/// Removes processed bytes from a direction's backlog counter.
pub(super) fn release_bytes(counted: &AtomicUsize, size: usize) {
    let mut held = counted.load(Ordering::SeqCst);
    loop {
        let next = held.saturating_sub(size);
        match counted.compare_exchange(held, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(actual) => held = actual,
        }
    }
}

/// Makes the daemon's action span a child of the Space's step.
fn action_span(traceparent: Option<&str>, bot: &str) -> tracing::Span {
    use opentelemetry::propagation::Extractor;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    struct Carrier<'a>(&'a str);
    impl Extractor for Carrier<'_> {
        fn get(&self, key: &str) -> Option<&str> {
            (key == "traceparent").then_some(self.0)
        }
        fn keys(&self) -> Vec<&str> {
            vec!["traceparent"]
        }
    }

    let span = tracing::info_span!(
        target: "neha::computer",
        "computer.action",
        bot_id = %bot,
        otel.kind = "server",
    );
    if let Some(traceparent) = traceparent {
        let parent = opentelemetry::global::get_text_map_propagator(|propagator| {
            propagator.extract(&Carrier(traceparent))
        });
        let _ = span.set_parent(parent);
    }
    span
}

/// Reports one Computer action's lifetime to the desktop shell.
///
/// A drop without a finish is a cancelled action: the reader drops the action
/// future when the Space sends Cancel, so the shell must still see the end.
struct ActionUse {
    bot: String,
    finished: bool,
}

impl ActionUse {
    fn start(bot: &str) -> Self {
        let bot_id = bot.to_owned();
        tracing::debug!(
            target: "neha::computer",
            event = "computer.action",
            phase = "started",
            bot_id = %bot,
            "a Computer action started"
        );
        emit_desktop_event(DesktopControlEvent::Action {
            phase: ActionPhase::Started,
            bot_id: bot_id.clone(),
            status: None,
        });
        Self {
            bot: bot_id,
            finished: false,
        }
    }

    fn finish(mut self, status: Option<String>) {
        self.finished = true;
        tracing::debug!(
            target: "neha::computer",
            event = "computer.action",
            phase = "finished",
            bot_id = %self.bot,
            status = ?status,
            "a Computer action finished"
        );
        emit_desktop_event(DesktopControlEvent::Action {
            phase: ActionPhase::Finished,
            bot_id: self.bot.clone(),
            status,
        });
    }
}

impl Drop for ActionUse {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        tracing::debug!(
            target: "neha::computer",
            event = "computer.action",
            phase = "cancelled",
            bot_id = %self.bot,
            "a Computer action was cancelled"
        );
        emit_desktop_event(DesktopControlEvent::Action {
            phase: ActionPhase::Cancelled,
            bot_id: self.bot.clone(),
            status: None,
        });
    }
}

/// Answers one frame from the Space.
pub(super) async fn execute_frame(context: FrameContext<'_>, frame: HostFrame) -> DeviceFrame {
    let FrameContext {
        hidden,
        denied,
        runtimes,
        active_workspace,
        workspace_history,
        current,
        worker,
        ..
    } = context;
    match frame {
        HostFrame::Ping => DeviceFrame::Pong,
        HostFrame::QueryPermissions => DeviceFrame::Permissions {
            permissions: if worker {
                vec![]
            } else {
                context.local_apps.permissions().await
            },
            desktop_power: None,
        },
        HostFrame::PermissionRequest {
            id,
            permission,
            open_settings,
        } => {
            if worker {
                DeviceFrame::Result {
                    id,
                    status: ActionStatus::Failed,
                    output: ToolOutput::full(
                        "a Hosted Worker has no Local permission guide; the Worker's permissions are managed with the worker deployment",
                    ),
                    picture: None,
                    ui_preview: None,
                }
            } else {
                match context
                    .local_apps
                    .request_permission(&permission, open_settings)
                    .await
                {
                    Ok(message) => DeviceFrame::Result {
                        id,
                        status: ActionStatus::Succeeded,
                        output: ToolOutput::full(message),
                        picture: None,
                        ui_preview: None,
                    },
                    Err(reason) => DeviceFrame::Result {
                        id,
                        status: ActionStatus::Failed,
                        output: ToolOutput::full(reason),
                        picture: None,
                        ui_preview: None,
                    },
                }
            }
        }
        // A screen frame is answered on the screen's own connection, so the
        // worker loop handles it before any frame reaches this call.
        HostFrame::ScreenOpen { session, .. } | HostFrame::ScreenClose { session } => {
            DeviceFrame::ScreenFailed {
                session,
                reason: "a screen frame reached the action path".to_owned(),
            }
        }
        // A screen's control and geometry frames are handled by the reader
        // before a frame reaches this path, so nothing here touches a screen
        // or an action.
        HostFrame::ControlMode { .. } | HostFrame::Control { .. } => DeviceFrame::Pong,
        HostFrame::ScreenGeometry { .. } | HostFrame::SetScreenGeometry { .. } => DeviceFrame::Pong,
        // A working-directory change is served by the reader before a frame
        // reaches the action queue; one that arrives here was not served.
        HostFrame::SetWorkspace { id, .. } => DeviceFrame::WorkspaceUpdated {
            id,
            workspace: None,
            error: Some(
                "this Computer cannot change its working directory on this channel".to_owned(),
            ),
        },
        HostFrame::SetMaxBackgroundProcesses { id, .. } => {
            DeviceFrame::MaxBackgroundProcessesUpdated {
                id,
                limit: None,
                error: Some(
                    "this Computer cannot change its background process limit on this channel"
                        .to_owned(),
                ),
            }
        }
        // The greeting was acknowledged before this channel served any
        // frame; a repeated acknowledgement needs no work. Cancel is handled
        // out of band by the reader.
        HostFrame::Welcome { .. } | HostFrame::HelloRejected { .. } | HostFrame::Cancel { .. } => {
            DeviceFrame::Pong
        }
        // Managed process sessions are answered by their own tasks beside the
        // reader, so a process frame that reaches the serial worker is a
        // support question, not an action.
        HostFrame::ProcessStart { id, .. }
        | HostFrame::ProcessRead { id, .. }
        | HostFrame::ProcessPeek { id, .. }
        | HostFrame::ProcessWrite { id, .. }
        | HostFrame::ProcessStop { id, .. }
        | HostFrame::ProcessList { id, .. } => DeviceFrame::Failed {
            id,
            message: "managed process sessions are not supported by this Computer".to_owned(),
        },
        HostFrame::CodingTranscriptSlice { id, .. } => DeviceFrame::Failed {
            id,
            message: "coding transcript reads are not supported by this Computer".to_owned(),
        },
        HostFrame::ProcessStopRun { .. } => DeviceFrame::Pong,
        // A scope stop is a notice the reader serves before this path, like a
        // Run's end: there is nothing to answer.
        HostFrame::ProcessStopScope { .. } => DeviceFrame::Pong,
        // Computer MCP frames are served beside the action queue, so one that
        // reaches the serial worker has no session to run in.
        HostFrame::McpList { id, .. } | HostFrame::McpCall { id, .. } => DeviceFrame::Failed {
            id,
            message: "Computer MCP requests are served beside the action queue".to_owned(),
        },
        // Computer MCP configuration requests are served beside the action
        // queue too; one that reaches the serial worker has no session to run
        // in.
        HostFrame::McpConfigGet { id } | HostFrame::McpConfigSet { id, .. } => {
            DeviceFrame::McpConfig {
                id,
                servers: Vec::new(),
                error: Some(
                    "Computer MCP configuration requests are served beside the action queue"
                        .to_owned(),
                ),
            }
        }
        // The one-way Bot-folder cleanup is served by the reader before this
        // path; nothing here answers it.
        HostFrame::RemoveEmptyBotDir { .. } => DeviceFrame::Pong,
        // An update is served beside the action queue; one that reaches the
        // serial worker was not served and says so for its own request.
        HostFrame::ApplyUpdate { request_id, .. } => DeviceFrame::UpdateProgress {
            request_id,
            stage: neha::computer::UpdateStage::Failed,
            progress_pct: None,
            message: Some("the update request reached the action queue".to_owned()),
        },
        HostFrame::Action {
            id,
            bot,
            mut action,
            bot_folder,
            ensure_shared,
            working_dir,
            working_dir_fallback,
            access,
            env,
            secret_files,
            traceparent,
            screen_generation,
            workspace: requested_workspace,
        } => {
            let activity = ActionUse::start(&bot);
            // A screen action belongs to the daemon, which owns the desktops:
            // it never reaches a Bot's shell runtime.
            if let neha_computer::channel::WireAction::Screen { command } = &mut action {
                let folder =
                    match crate::resident::effective_bot_folder(&bot, bot_folder.as_deref()) {
                        Ok(folder) => folder,
                        Err(message) => {
                            activity.finish(Some("Failed".to_owned()));
                            return DeviceFrame::Result {
                                id,
                                status: ActionStatus::Failed,
                                output: ToolOutput::full(message),
                                picture: None,
                                ui_preview: None,
                            };
                        }
                    };
                let result = super::screen::execute_screen_action(
                    context,
                    id,
                    &bot,
                    &folder,
                    command,
                    screen_generation,
                )
                .await;
                zeroize_screen_secret(command);
                activity.finish(None);
                return result;
            }
            let requested_working_dir = working_dir;
            let (working_dir, precheck_note) = crate::resident::working_directory_with_fallback(
                requested_working_dir.as_deref(),
                working_dir_fallback,
                worker,
            );
            let workspace = match request_workspace(
                requested_workspace.as_deref(),
                active_workspace,
                workspace_history,
                hidden,
                denied,
                worker,
            ) {
                Ok(workspace) => workspace,
                Err(message) => return DeviceFrame::Failed { id, message },
            };
            let runtime = match bot_runtime(
                &workspace,
                hidden,
                denied,
                runtimes,
                &bot,
                bot_folder.as_deref(),
                &access,
                working_dir.as_deref(),
                working_dir_fallback,
                ensure_shared,
                worker,
            ) {
                Ok(runtime) => runtime,
                Err(message) => return DeviceFrame::Failed { id, message },
            };
            let fallback_note = precheck_note.or_else(|| {
                runtime.cwd_fallback().then(|| {
                    crate::resident::configured_folder_fallback_note(
                        requested_working_dir.as_deref().unwrap_or_default(),
                    )
                })
            });
            // A Bot's shell gets no desktop handle: the screen is the
            // daemon's own, and a shell that could name a display would act
            // on the screen without a screen action the record sees. The
            // desktop's own programs are started with their display
            // internally.
            let mut env = env;
            // A direct Local Computer reaches its Space through the local
            // bridge; the Bot's shell gets the bridge origin and its gate
            // cookie so `neha-worker` talks to the bridge like the daemon.
            context.config.apply_bridge_env(&mut env);
            runtime.set_env(env);
            runtime.set_secret_files(secret_files);
            // The worker finds the running action here when the channel goes
            // away, so it can stop the child it owns.
            *current.lock().expect("current action lock") = Some(Arc::clone(&runtime));
            let span = action_span(traceparent.as_deref(), &bot);
            let document_result = matches!(action, crate::WireAction::Document { .. });
            let result = {
                use tracing::Instrument as _;
                runtime
                    .execute(action.into())
                    .instrument(span.clone())
                    .await
            };
            let pictures = if document_result {
                runtime.take_pictures().iter().map(wire_picture).collect()
            } else {
                Vec::new()
            };
            let picture = (!document_result)
                .then(|| runtime.take_picture().map(|picture| wire_picture(&picture)))
                .flatten();
            span.in_scope(|| activity.finish(Some(format!("{:?}", result.status))));
            *current.lock().expect("current action lock") = None;
            let status = result.status;
            let mut output = result.output;
            if let Some(note) = &fallback_note {
                output.text = format!("{note}\n{}", output.text);
            }
            if document_result {
                DeviceFrame::DocumentResult {
                    id,
                    status,
                    output,
                    pictures,
                }
            } else {
                DeviceFrame::Result {
                    id,
                    status,
                    output,
                    picture,
                    ui_preview: None,
                }
            }
        }
        HostFrame::Read {
            id,
            bot,
            bot_folder,
            path,
            working_dir,
            working_dir_fallback,
            access,
            workspace: requested_workspace,
        } => {
            let (working_dir, _) = crate::resident::working_directory_with_fallback(
                working_dir.as_deref(),
                working_dir_fallback,
                worker,
            );
            let workspace = match request_workspace(
                requested_workspace.as_deref(),
                active_workspace,
                workspace_history,
                hidden,
                denied,
                worker,
            ) {
                Ok(workspace) => workspace,
                Err(message) => return DeviceFrame::Failed { id, message },
            };
            match read_for_run(
                &workspace,
                hidden,
                denied,
                runtimes,
                &bot,
                bot_folder.as_deref(),
                &access,
                working_dir.as_deref(),
                working_dir_fallback,
                worker,
                &path,
            )
            .await
            {
                Ok(bytes) => DeviceFrame::Bytes {
                    id,
                    bytes: encode_bytes(&bytes),
                },
                Err(message) => DeviceFrame::Failed { id, message },
            }
        }
        HostFrame::Write {
            id,
            bot,
            bot_folder,
            path,
            bytes,
            working_dir,
            working_dir_fallback,
            access,
            workspace: requested_workspace,
        } => {
            let requested_working_dir = working_dir;
            let (working_dir, precheck_note) = crate::resident::working_directory_with_fallback(
                requested_working_dir.as_deref(),
                working_dir_fallback,
                worker,
            );
            let workspace = match request_workspace(
                requested_workspace.as_deref(),
                active_workspace,
                workspace_history,
                hidden,
                denied,
                worker,
            ) {
                Ok(workspace) => workspace,
                Err(message) => return DeviceFrame::Failed { id, message },
            };
            match open_delivery(
                &workspace,
                hidden,
                denied,
                runtimes,
                &bot,
                bot_folder.as_deref(),
                access.full_access,
                &access.write_roots,
                working_dir.as_deref(),
                working_dir_fallback,
                worker,
            ) {
                Ok(runtime) => {
                    let fallback_note = precheck_note.or_else(|| {
                        runtime.cwd_fallback().then(|| {
                            crate::resident::configured_folder_fallback_note(
                                requested_working_dir.as_deref().unwrap_or_default(),
                            )
                        })
                    });
                    match decode_bytes(&bytes) {
                        Ok(bytes) => match deliver_file(&runtime, &path, bytes).await {
                            Ok(length) => {
                                write_receipt_with_note(id, &path, length, fallback_note.as_deref())
                            }
                            Err(error) => DeviceFrame::Failed {
                                id,
                                message: error.to_string(),
                            },
                        },
                        Err(error) => DeviceFrame::Failed {
                            id,
                            message: error.to_string(),
                        },
                    }
                }
                Err(message) => DeviceFrame::Failed { id, message },
            }
        }
    }
}

/// A process boundary lets the daemon cancel a stalled native display probe.
async fn local_screen_available() -> (bool, bool) {
    use std::process::Stdio;
    #[cfg(target_os = "linux")]
    if !crate::screen_backend::wayland::session_is_wayland()
        && std::env::var_os("DISPLAY").is_none_or(|display| display.is_empty())
    {
        return (false, false);
    }
    // On Wayland the child checks that the desktop portal exposes Screenshot
    // and a keyboard-capable RemoteDesktop session. That probe is optimistic:
    // the portal's consent dialog is shown on first control use, not here.
    let Ok(exe) = std::env::current_exe() else {
        return (false, false);
    };
    let mut command = tokio::process::Command::new(exe);
    command
        .args(["computer", "probe-screen"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(2), command.output()).await {
        Ok(Ok(output)) if output.status.success() => (true, output.stdout.trim_ascii() == b"true"),
        _ => (false, false),
    }
}

/// The platform this daemon runs on, as its greeting names it.
fn platform_os() -> Option<PlatformOs> {
    if cfg!(target_os = "linux") {
        Some(PlatformOs::Linux)
    } else if cfg!(target_os = "macos") {
        Some(PlatformOs::Macos)
    } else if cfg!(windows) {
        Some(PlatformOs::Windows)
    } else {
        None
    }
}

fn make_local_apps(worker: bool, computer_home: Option<&Path>) -> Arc<LocalApps> {
    Arc::new(
        (!worker)
            .then(|| {
                computer_home
                    .map(Path::to_path_buf)
                    .or_else(|| super::config::config_directory().ok())
            })
            .flatten()
            .map(|path| LocalApps::new(&path))
            .unwrap_or_default(),
    )
}

/// Answers a Write that succeeded: the protocol has no dedicated receipt frame.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn write_receipt(id: u64, path: &str, bytes: usize) -> DeviceFrame {
    write_receipt_with_note(id, path, bytes, None)
}

/// Answers a Write that succeeded, leading the receipt with a fallback note
/// when a configured working folder was missing and the Bot's folder served it.
fn write_receipt_with_note(
    id: u64,
    path: &str,
    bytes: usize,
    fallback_note: Option<&str>,
) -> DeviceFrame {
    let receipt = format!("wrote {bytes} bytes to {path}");
    let text = match fallback_note {
        Some(note) => format!("{note}\n{receipt}"),
        None => receipt,
    };
    DeviceFrame::Result {
        id,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full(text),
        picture: None,
        ui_preview: None,
    }
}

/// Encodes File bytes for a frame.
pub(super) fn encode_bytes(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes File bytes from a frame.
pub(super) fn decode_bytes(text: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|error| format!("the File bytes are not URL-safe base64: {error}"))
}

/// Sends one frame to the Space.
async fn send(socket: &mut Socket, frame: &DeviceFrame, write_timeout: Duration) -> Result<()> {
    let text = serde_json::to_string(frame).context("cannot write the frame")?;
    tokio::time::timeout(write_timeout, socket.send(Message::Text(text.into())))
        .await
        .context("the Space stopped reading before the frame was sent")?
        .context("cannot send the frame")
}

/// Returns the WebSocket address of one Space's Computer channel.
pub(super) fn socket_url(space_url: &str) -> Result<String> {
    let base = normalized_any_space_url(space_url)?;
    let socket = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        bail!("the Space URL must start with http:// or https://");
    };

    Ok(format!("{socket}{}", endpoints::COMPUTER_SOCKET))
}

/// Returns the WebSocket address a worker reaches its public Space through.
pub(super) fn socket_url_worker(space_url: &str) -> Result<String> {
    let base = normalized_worker_url(space_url)?;
    let socket = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        bail!("the Space URL must start with http:// or https://");
    };

    Ok(format!("{socket}{}", endpoints::COMPUTER_SOCKET))
}

/// Clears plaintext a secret-bearing screen command held after it ran.
///
/// The action frame owns the only copy the daemon keeps; the browser and
/// screen backends copy what they need for the injection and return before the
/// worker clears the frame.
fn zeroize_screen_secret(command: &mut crate::screen_driver::ScreenCommand) {
    use zeroize::Zeroize as _;
    match command {
        crate::screen_driver::ScreenCommand::TypeSecret { text }
        | crate::screen_driver::ScreenCommand::AppTypeSecret { text, .. } => text.zeroize(),
        crate::screen_driver::ScreenCommand::BrowserAct {
            action: neha::computer::BrowserAction::FillSecret { text, .. },
        } => text.zeroize(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::{ActionStatus, DeviceFrame, HostFrame, ToolOutput, WirePicture};
    use tokio::sync::mpsc;

    use super::{OUTBOUND_QUEUE_BYTES, PICTURE_NOT_SENT, connection_token, queue_answer};

    /// Every connection mints its own generation, so two connections of one
    /// Computer cannot produce the same session id from the same counter.
    #[test]
    fn a_connection_generation_never_repeats() {
        let first = connection_token();
        let second = connection_token();
        assert_eq!(first.len(), 32, "a 128-bit value in hex: {first}");
        assert_ne!(first, second, "two connections share a generation");
    }

    #[test]
    fn update_gate_refusals_name_the_request_that_did_not_start() {
        let action = super::update_busy_refusal(&HostFrame::Action {
            id: 7,
            bot: "bot".to_owned(),
            action: neha_computer::channel::WireAction::Shell {
                command: "true".to_owned(),
            },
            bot_folder: None,
            ensure_shared: false,
            working_dir: None,
            working_dir_fallback: false,
            access: Default::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
            workspace: None,
        });
        assert!(matches!(
            action,
            DeviceFrame::Result {
                id: 7,
                status: ActionStatus::Failed,
                ..
            }
        ));
        let read = super::update_busy_refusal(&HostFrame::Read {
            id: 8,
            bot: "bot".to_owned(),
            bot_folder: None,
            path: "file".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: Default::default(),
            workspace: None,
        });
        assert!(matches!(read, DeviceFrame::Failed { id: 8, .. }));
    }

    #[test]
    fn a_failed_rollback_report_keeps_the_record_and_backup_for_the_next_start() {
        use super::super::update_pending::PendingUpdate;
        use super::{Due, UpdateHandshake};

        let home = tempfile::tempdir().unwrap();
        let backup = home.path().join("neha.prev");
        std::fs::write(&backup, b"previous executable").unwrap();
        let pending = PendingUpdate {
            request_id: "update-1".to_owned(),
            space_key: "https://space.example".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: backup.clone(),
            ui_backup_path: None,
            started_at: Some(1_000),
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        pending.write(home.path()).unwrap();
        let handshake = UpdateHandshake {
            pending: std::sync::Mutex::new(Some(Due {
                pending: pending.clone(),
                failure: Some("the previous executable could not be restored".to_owned()),
                welcomed: false,
                unrecoverable: false,
            })),
            computer_home: home.path().to_path_buf(),
        };
        handshake.finish(Due {
            pending: pending.clone(),
            failure: Some("the previous executable could not be restored".to_owned()),
            welcomed: true,
            unrecoverable: false,
        });
        assert_eq!(
            PendingUpdate::read(home.path()).unwrap(),
            Some(pending.clone())
        );
        assert!(
            backup.exists(),
            "a failed rollback never deletes the recovery copy"
        );
        assert!(handshake.pending.lock().unwrap().is_some());

        // Once the restored executable reports RolledBack, the record and
        // backup are finally consumed.
        handshake.finish(Due {
            pending,
            failure: None,
            welcomed: true,
            unrecoverable: false,
        });
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), None);
        assert!(!backup.exists());
        assert!(handshake.pending.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn settle_without_remote_update_capability_disarms_rollback_without_sending_progress() {
        use super::super::update_pending::PendingUpdate;
        use super::{Due, UpdateHandshake};
        use futures_util::StreamExt as _;
        use tokio::net::TcpListener;

        let home = tempfile::tempdir().unwrap();
        let backup = home.path().join("neha.prev");
        std::fs::write(&backup, b"previous executable").unwrap();
        let pending = PendingUpdate {
            request_id: "update-v28".to_owned(),
            space_key: "https://space.example".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: backup.clone(),
            ui_backup_path: None,
            started_at: Some(1_000),
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        pending.write(home.path()).unwrap();
        let handshake = UpdateHandshake {
            pending: std::sync::Mutex::new(Some(Due {
                pending,
                failure: None,
                welcomed: false,
                unrecoverable: false,
            })),
            computer_home: home.path().to_path_buf(),
        };
        assert!(handshake.deadline().is_some());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            tokio::time::timeout(Duration::from_millis(150), ws.next()).await
        });
        let (mut client, _) =
            tokio_tungstenite::connect_async(format!("ws://{address}/api/computer/socket"))
                .await
                .unwrap();

        let (_stop_tx, mut stopped) = tokio::sync::watch::channel(false);
        handshake
            .settle(
                &mut client,
                &mut stopped,
                false,
                super::ChannelTimings::default().write_timeout,
            )
            .await
            .unwrap();
        assert!(
            handshake.deadline().is_none(),
            "settling on an older Space must disarm the rollback timer"
        );
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), None);
        assert!(!backup.exists());

        assert!(
            server.await.unwrap().is_err(),
            "no UpdateProgress frame may be written to a Space without remote_update"
        );
    }

    /// A failed resize is answered with the refusal and then closes the
    /// channel, so the Space's reconnect restates the recorded size instead of
    /// serving actions on a desktop whose size could not be applied.
    #[test]
    fn a_failed_resize_answer_restarts_the_channel() {
        let (answer, close) = super::screen_geometry_answer(7, Ok(()));
        assert_eq!(
            answer,
            DeviceFrame::ScreenGeometryApplied { id: 7, error: None }
        );
        assert!(!close, "a successful resize keeps the channel");
        for error in [
            crate::screen::ScreenError::Resize("the X server refused it".to_owned()),
            crate::screen::ScreenError::ResizeUncertain(
                "a desktop could not be restored".to_owned(),
            ),
        ] {
            let (answer, close) = super::screen_geometry_answer(8, Err(error));
            match answer {
                DeviceFrame::ScreenGeometryApplied {
                    id: 8,
                    error: Some(message),
                } => assert!(
                    message.contains("could not be resized"),
                    "the refusal reaches the Space: {message}"
                ),
                other => panic!("expected a refused size answer, got {other:?}"),
            }
            assert!(close, "a failed resize restarts the channel");
        }
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn a_worker_image_read_returns_its_picture_in_the_result_frame() {
        use crate::daemon::test_support::{config, empty_runtimes, execute_worker_frame};
        use crate::{HostFrame, WireAction};
        use neha_computer::channel::AccessFrame;

        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let folder = workspace.join(&bot);
        std::fs::create_dir_all(&folder).unwrap();
        let picture = crate::encode_picture(&[20, 40, 60], 1, 1).unwrap();
        std::fs::write(folder.join("photo.jpg"), &picture.bytes).unwrap();
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = std::sync::Mutex::new(None);

        let answer = execute_worker_frame(
            &config,
            &runtimes,
            &current,
            HostFrame::Action {
                working_dir_fallback: false,
                id: 7,
                bot,
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::ReadFile {
                    path: "photo.jpg".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
        )
        .await;

        let DeviceFrame::Result {
            id: _,
            status,
            ref output,
            picture: Some(ref wire),
            ui_preview: None,
        } = answer
        else {
            panic!("the image read returned no picture: {answer:?}");
        };
        assert_eq!(status, ActionStatus::Succeeded);
        assert!(
            output.text.starts_with("image:")
                && output.text.contains("photo.jpg (JPEG, 1x1,")
                && output.text.ends_with(" bytes)"),
            "{}",
            output.text
        );
        assert_eq!(wire.media_type, "image/jpeg");
        assert_eq!((wire.width, wire.height), (1, 1));
    }

    #[tokio::test]
    async fn a_panicked_channel_task_is_typed_without_its_payload() {
        let task = tokio::spawn(async { panic!("a private payload") });
        let joined = task.await.unwrap_err();
        let error = super::channel_join_error(joined);
        assert!(error.downcast_ref::<super::ChannelPanic>().is_some());
        assert!(!error.to_string().contains("private payload"));
    }

    #[tokio::test]
    async fn a_stop_cancels_an_in_flight_connection_step_before_runtime_shutdown() {
        let (stop, _) = tokio::sync::watch::channel(false);
        let mut stopped = stop.subscribe();
        let task = tokio::spawn(async move {
            super::channel_step(
                &mut stopped,
                std::future::pending::<Result<(), anyhow::Error>>(),
            )
            .await
        });
        stop.send_replace(true);
        let result = task.await.unwrap().unwrap();
        assert!(result.is_none());
    }

    /// A succeeded screenshot result, with or without its picture.
    fn screenshot(with_picture: bool) -> DeviceFrame {
        DeviceFrame::Result {
            id: 3,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 1x1 (4 bytes)"),
            picture: with_picture.then(|| WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: "AAEC/w".to_owned(),
                width: 1,
                height: 1,
                display_width: 1,
                display_height: 1,
            }),
            ui_preview: None,
        }
    }

    /// The failure a screenshot result reports when its picture is dropped.
    fn picture_not_sent() -> DeviceFrame {
        DeviceFrame::Result {
            id: 3,
            status: ActionStatus::Failed,
            output: ToolOutput::full(PICTURE_NOT_SENT),
            picture: None,
            ui_preview: None,
        }
    }

    #[tokio::test]
    async fn a_picture_that_cannot_fit_the_answer_budget_is_reported_not_claimed() {
        // Leave room for a picture-less result but not for the picture.
        let with_picture = serde_json::to_string(&screenshot(true)).unwrap().len();
        let without_picture = serde_json::to_string(&picture_not_sent()).unwrap().len();
        assert!(with_picture > without_picture + 10);
        let outbound = AtomicUsize::new(OUTBOUND_QUEUE_BYTES - without_picture - 10);
        let (answers, mut queued) = mpsc::channel(4);

        assert!(queue_answer(&answers, &outbound, screenshot(true)).await);
        let (text, _) = queued.recv().await.expect("the fallback answer is queued");
        let answer: DeviceFrame = serde_json::from_str(&text).unwrap();
        assert_eq!(
            answer,
            picture_not_sent(),
            "a picture the queue cannot hold must not look like a success"
        );
    }

    #[tokio::test]
    async fn a_document_result_with_pictures_that_cannot_fit_the_answer_budget_is_reported_not_claimed()
     {
        let picture = WirePicture {
            media_type: "image/jpeg".to_owned(),
            bytes: "AAEC/w".to_owned(),
            width: 1,
            height: 1,
            display_width: 1,
            display_height: 1,
        };
        let with_pictures = DeviceFrame::DocumentResult {
            id: 4,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(
                "Rendered 2 image(s) of report.docx (2 total) at 144 DPI using libreoffice.",
            ),
            pictures: vec![picture.clone(), picture],
        };
        let failed = DeviceFrame::DocumentResult {
            id: 4,
            status: ActionStatus::Failed,
            output: ToolOutput::full(PICTURE_NOT_SENT),
            pictures: Vec::new(),
        };
        let with_pictures_size = serde_json::to_string(&with_pictures).unwrap().len();
        let failed_size = serde_json::to_string(&failed).unwrap().len();
        assert!(with_pictures_size > failed_size + 10);
        let outbound = AtomicUsize::new(OUTBOUND_QUEUE_BYTES - failed_size - 10);
        let (answers, mut queued) = mpsc::channel(4);

        assert!(queue_answer(&answers, &outbound, with_pictures).await);
        let (text, _) = queued.recv().await.expect("the fallback answer is queued");
        let answer: DeviceFrame = serde_json::from_str(&text).unwrap();
        assert_eq!(
            answer, failed,
            "rendered pages the queue cannot hold must not look like a success"
        );
    }

    #[tokio::test]
    async fn a_screenshot_result_queues_with_its_picture() {
        let outbound = AtomicUsize::new(0);
        let (answers, mut queued) = mpsc::channel(4);

        assert!(queue_answer(&answers, &outbound, screenshot(true)).await);
        let (text, _) = queued.recv().await.expect("the answer is queued");
        let answer: DeviceFrame = serde_json::from_str(&text).unwrap();
        assert!(
            matches!(
                answer,
                DeviceFrame::Result {
                    status: ActionStatus::Succeeded,
                    picture: Some(_),
                    ..
                }
            ),
            "{answer:?}"
        );
        assert_eq!(outbound.load(Ordering::SeqCst), text.len());
    }

    #[tokio::test]
    #[allow(clippy::result_large_err)]
    async fn connect_websocket_dials_loopback_for_localhost_subdomains_and_preserves_host() {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_host = format!("neha-test.localhost:{port}");
        let expected_for_server = expected_host.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut seen_host = None;
            let _ws = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                 response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                    seen_host = request
                        .headers()
                        .get(tokio_tungstenite::tungstenite::http::header::HOST)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    Ok(response)
                },
            )
            .await
            .unwrap();
            assert_eq!(seen_host.as_deref(), Some(expected_for_server.as_str()));
        });

        let request = format!("ws://{expected_host}/api/computer/socket")
            .into_client_request()
            .unwrap();
        let (mut socket, _) = super::connect_websocket(request, None, true).await.unwrap();
        let tcp = match socket.get_ref() {
            tokio_tungstenite::MaybeTlsStream::Plain(tcp) => tcp,
            _ => panic!("a ws:// connection is plain TCP"),
        };
        assert!(
            socket2::SockRef::from(tcp).keepalive().unwrap(),
            "the channel turns on TCP keepalive"
        );
        let _ = socket.close(None).await;
        server.await.unwrap();
    }

    /// A TCP connection whose WebSocket upgrade never receives an answer must
    /// time out as a retryable I/O error, so the daemon backs off and dials
    /// again instead of hanging the channel or treating it as a refusal.
    #[tokio::test]
    #[allow(clippy::result_large_err)]
    async fn connect_websocket_times_out_when_the_upgrade_never_answers() {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            // Accepted and never answered: a blackholed WebSocket upgrade.
            std::future::pending::<()>().await;
        });
        let request = format!("ws://127.0.0.1:{port}/api/computer/socket")
            .into_client_request()
            .unwrap();

        let error = tokio::time::timeout(
            Duration::from_secs(5),
            super::connect_websocket_with_timeout(request, None, true, Duration::from_millis(200)),
        )
        .await
        .expect("the handshake times out instead of hanging")
        .expect_err("a blackholed handshake cannot connect");
        let error = anyhow::Error::new(error);
        assert!(!super::refused_credential(&error), "{error:#}");
        assert!(super::http_status(&error).is_none(), "{error:#}");
        match error.downcast_ref::<tokio_tungstenite::tungstenite::Error>() {
            Some(tokio_tungstenite::tungstenite::Error::Io(io)) => assert_eq!(
                io.kind(),
                std::io::ErrorKind::TimedOut,
                "a handshake timeout is a retryable I/O timeout: {io}"
            ),
            other => panic!("expected a timed-out I/O error, got {other:?}"),
        }
        server.abort();
    }

    /// A Space that stops reading its answers is disconnected by the socket
    /// write deadline instead of pinning the channel and its queued answers
    /// forever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_space_that_stops_reading_is_disconnected_by_the_write_deadline() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;

        use crate::daemon::test_support::{config, runtimes_with, serve_channel_with_timings};
        use crate::{HostFrame, LocalRuntime, ProcessManager};
        use neha_computer::channel::AccessFrame;

        let workspace = tempfile::tempdir().unwrap();
        let bot = neha::id::Id::new().to_string();
        let folder = workspace.path().join(&bot);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("big.bin"), vec![7_u8; 4 * 1024 * 1024]).unwrap();
        let config = config(workspace.path().to_path_buf());
        let runtimes = runtimes_with(&bot, LocalRuntime::new(&folder).unwrap());
        let processes = std::sync::Arc::new(ProcessManager::with_scope("test-stops-reading"));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let space = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let sync = socket.next().await.unwrap().unwrap();
            assert!(
                matches!(sync, Message::Text(_)),
                "the channel announces its sessions first"
            );
            for id in 1..=5 {
                let read = HostFrame::Read {
                    id,
                    bot: bot.clone(),
                    bot_folder: None,
                    path: "big.bin".to_owned(),
                    working_dir: None,
                    working_dir_fallback: false,
                    access: AccessFrame::default(),

                    workspace: None,
                };
                socket
                    .send(Message::Text(serde_json::to_string(&read).unwrap().into()))
                    .await
                    .unwrap();
            }
            // Never read an answer; hold the socket open past the deadline.
            std::future::pending::<()>().await;
        });
        let (socket, _) =
            tokio_tungstenite::connect_async(format!("ws://{address}/api/computer/socket"))
                .await
                .unwrap();

        let timings = super::ChannelTimings {
            write_timeout: Duration::from_millis(250),
            ..super::ChannelTimings::default()
        };
        let error = tokio::time::timeout(
            Duration::from_secs(10),
            serve_channel_with_timings(&config, &[], &[], socket, runtimes, processes, timings),
        )
        .await
        .expect("a Space that stops reading must not hang the daemon")
        .expect_err("a Space that stops reading is disconnected");
        assert!(error.to_string().contains("writer"), "{error}");

        space.abort();
    }

    #[test]
    fn a_worker_greeting_reports_image_tools_without_changing_a_local_shape() {
        let tools = [
            neha::computer::WORKER_HAS_SCREEN_CAPABILITY,
            neha::computer::WORKER_HAS_LIBREOFFICE_CAPABILITY,
        ];
        let worker = super::hello_capabilities(crate::CHANNEL_VERSION, true, &tools, true);
        assert!(worker.contains(&"has_screen".to_owned()));
        assert!(worker.contains(&"has_libreoffice".to_owned()));
        assert!(
            !worker.contains(&crate::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned()),
            "a Hosted Worker never reports the Desktop shell capability"
        );

        let local = super::hello_capabilities(crate::CHANNEL_VERSION, false, &tools, false);
        assert_eq!(local, crate::ChannelCapabilities::advertised());
        assert!(local.contains(&crate::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()));
        assert!(!worker.contains(&crate::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()));

        let desktop = super::hello_capabilities(crate::CHANNEL_VERSION, false, &tools, true);
        assert!(desktop.contains(&crate::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned()));
        let without = desktop
            .iter()
            .filter(|name| *name != crate::DESKTOP_REMOTE_INSTALL_CAPABILITY)
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(without, crate::ChannelCapabilities::advertised());
    }

    #[test]
    fn a_limit_change_refuses_worker_pinned_and_out_of_range_before_touching_the_store() {
        let processes = crate::ProcessManager::with_scope("test-limit-answer");
        assert_eq!(
            super::set_max_background_processes_answer(1, 25, true, false, &processes, None),
            DeviceFrame::MaxBackgroundProcessesUpdated {
                id: 1,
                limit: None,
                error: Some(
                    "a Hosted Computer's background process limit cannot be changed".to_owned()
                ),
            }
        );
        assert_eq!(
            super::set_max_background_processes_answer(2, 25, false, true, &processes, None),
            DeviceFrame::MaxBackgroundProcessesUpdated {
                id: 2,
                limit: None,
                error: Some(
                    "this Computer's background process limit is pinned by its launch option or NEHA_MAX_BACKGROUND_PROCESSES"
                        .to_owned(),
                ),
            }
        );
        for limit in [0, 101] {
            assert_eq!(
                super::set_max_background_processes_answer(
                    3, limit, false, false, &processes, None
                ),
                DeviceFrame::MaxBackgroundProcessesUpdated {
                    id: 3,
                    limit: None,
                    error: Some(
                        "the background process limit must be between 1 and 100".to_owned()
                    ),
                }
            );
        }
        assert_eq!(
            processes.max_background_per_computer(),
            neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
        );
    }
}

#[cfg(all(test, unix, feature = "test-support"))]
mod background_channel_tests {
    //! One real channel over a loopback socket: a disconnect must end the
    //! Run-bound sessions, keep the background one, and the next connection
    //! must announce the survivor before replaying what happened offline.

    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use futures_util::{SinkExt as _, StreamExt as _};
    use neha::record::ScreenGeometry;
    use tokio_tungstenite::tungstenite::Message;

    use crate::HeldInput;
    use crate::resident::Runtimes;
    use crate::screen_backend::{InjectCancel, InjectError, InjectOutcome};
    use crate::{
        DesktopSettings, Desktops, DeviceFrame, HostFrame, ProcessManager, ProcessReply,
        ScreenError,
    };
    use neha_computer::channel::AccessFrame;
    use neha_computer::channel::ControlEvent;
    use neha_computer::channel::McpServerState;
    use neha_computer::local::mcp::McpHost;

    use super::super::test_support::config as test_config;

    /// One start frame for a long-running session.
    fn start(bot: &str, id: u64, run: &str, background: bool) -> HostFrame {
        HostFrame::ProcessStart {
            working_dir_fallback: false,
            id,
            bot: bot.to_owned(),
            bot_folder: None,
            ensure_shared: false,
            run: run.to_owned(),
            command: if background {
                "sleep 0.2; exit 5".to_owned()
            } else {
                "sleep 30".to_owned()
            },
            pty: false,
            working_dir: None,
            cwd: None,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms: 0,
            background,
            owner_key: background.then(|| "owner-1".to_owned()),
            label: background.then(|| "a background session".to_owned()),
            notify_on_exit: background,
            watch_idle_secs: None,
            watch_max_secs: None,
            max_ttl_secs: None,
            unwatched_idle_ttl_secs: None,

            workspace: None,
        }
    }

    /// Serves one channel with an explicit Workspace state and fixture inputs.
    #[allow(clippy::too_many_arguments)]
    async fn serve_with_state(
        config: &super::super::Config,
        stream: tokio::net::TcpStream,
        processes: Arc<ProcessManager>,
        worker: bool,
        local_control: bool,
        input: Option<Arc<dyn super::ScreenInput>>,
        desktops: Option<Arc<Desktops>>,
        mcp: Option<Arc<McpHost>>,
        hidden: Vec<PathBuf>,
        denied: Vec<PathBuf>,
        active_workspace: Arc<std::sync::RwLock<PathBuf>>,
        runtimes: Runtimes,
        workspace_store: Option<super::super::WorkspaceStore>,
    ) -> anyhow::Result<()> {
        let stream = tokio_tungstenite::MaybeTlsStream::Plain(stream);
        let socket = tokio_tungstenite::accept_async(stream)
            .await
            .expect("the test channel upgrades");
        let (stop, _) = tokio::sync::watch::channel(false);
        let workspace_history = Arc::new(Mutex::new(HashSet::new()));
        let mcp = mcp.unwrap_or_else(|| {
            Arc::new(McpHost::from_config(
                PathBuf::new(),
                neha_computer::local::mcp::McpConfig::default(),
            ))
        });
        super::serve_channel(super::ChannelDeps {
            config,
            hidden: &hidden,
            denied: &denied,
            worker,
            socket,
            runtimes,
            processes,
            local_apps: Arc::new(crate::screen_backend::LocalApps::default()),
            local_control,
            stop,
            machine: None,
            screen_input: input,
            desktops_override: desktops,
            mcp,
            active_workspace,
            workspace_history,
            workspace_store,
            work: Arc::new(super::super::work::WorkTracker::default()),
            space_channel_version: Some(super::CHANNEL_VERSION),
            timings: super::ChannelTimings::default(),
            computer_home: None,
            desktop_managed: false,
            desktop_inbound: None,
            desktop_power: super::DesktopPowerCell::default(),
        })
        .await
    }

    /// Opens one test channel with an explicit Workspace state and fixture
    /// inputs, returning a client the caller keeps its handles through.
    #[allow(clippy::too_many_arguments)]
    async fn connect_with_state(
        processes: Arc<ProcessManager>,
        config: super::super::Config,
        worker: bool,
        local_control: bool,
        input: Option<Arc<dyn super::ScreenInput>>,
        desktops: Option<Arc<Desktops>>,
        mcp: Option<Arc<McpHost>>,
        hidden: Vec<PathBuf>,
        denied: Vec<PathBuf>,
        active_workspace: Arc<std::sync::RwLock<PathBuf>>,
        runtimes: Runtimes,
        workspace_store: Option<super::super::WorkspaceStore>,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listening socket");
        let address = listener.local_addr().expect("a bound address");
        let server_processes = Arc::clone(&processes);
        let server_config = config.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("a test connection");
            serve_with_state(
                &server_config,
                stream,
                server_processes,
                worker,
                local_control,
                input,
                desktops,
                mcp,
                hidden,
                denied,
                active_workspace,
                runtimes,
                workspace_store,
            )
            .await
        });
        let tcp = tokio::net::TcpStream::connect(address)
            .await
            .expect("the test client connects");
        let stream = tokio_tungstenite::MaybeTlsStream::Plain(tcp);
        let (client, _) = tokio_tungstenite::client_async("ws://localhost/socket", stream)
            .await
            .expect("the test client upgrades");
        (client, server)
    }

    /// Opens one client side of the test channel, on a fresh loopback
    /// listener and with a manager the caller names.
    async fn connect_with(
        processes: Arc<ProcessManager>,
        config: super::super::Config,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        connect_with_worker(processes, config, true).await
    }

    /// Opens one client side of a test channel as a Hosted Worker or a Local
    /// daemon.
    async fn connect_with_worker(
        processes: Arc<ProcessManager>,
        config: super::super::Config,
        worker: bool,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        connect_with_input(processes, config, worker, false, None, None).await
    }

    /// Opens one client side of a test channel with an optional scripted
    /// screen input and Local control availability.
    async fn connect_with_input(
        processes: Arc<ProcessManager>,
        config: super::super::Config,
        worker: bool,
        local_control: bool,
        input: Option<Arc<dyn super::ScreenInput>>,
        desktops: Option<Arc<Desktops>>,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        connect_with_input_mcp(
            processes,
            config,
            worker,
            local_control,
            input,
            desktops,
            None,
        )
        .await
    }

    /// Opens one client side of a test channel with a supplied MCP host.
    async fn connect_with_input_mcp(
        processes: Arc<ProcessManager>,
        config: super::super::Config,
        worker: bool,
        local_control: bool,
        input: Option<Arc<dyn super::ScreenInput>>,
        desktops: Option<Arc<Desktops>>,
        mcp: Option<Arc<McpHost>>,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        let active_workspace = Arc::new(std::sync::RwLock::new(config.workspace.clone()));
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        connect_with_state(
            processes,
            config,
            worker,
            local_control,
            input,
            desktops,
            mcp,
            Vec::new(),
            Vec::new(),
            active_workspace,
            runtimes,
            None,
        )
        .await
    }

    /// Reads the frames a client expects, in order.
    async fn next_device(
        client: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> DeviceFrame {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), client.next())
                .await
                .expect("a frame arrives")
                .expect("the channel stays open")
                .expect("the frame reads");
            if let Message::Text(text) = message {
                return serde_json::from_str(text.as_str()).expect("a device frame");
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_screen_size_request_is_acknowledged_after_it_applies_and_refused_locally() {
        let workspace_dir = tempfile::tempdir().expect("a temporary directory");
        let config = test_config(workspace_dir.path().to_path_buf());
        let processes = Arc::new(ProcessManager::with_scope("test-computer-screen-size"));
        let (mut worker, server) = connect_with(Arc::clone(&processes), config.clone()).await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut worker).await else {
            panic!("the first frame announces the background sessions");
        };

        // A Worker with no desktop running applies the tier for the next start
        // and then acknowledges the request.
        let request = HostFrame::SetScreenGeometry {
            id: 41,
            geometry: ScreenGeometry::Hd,
        };
        worker
            .send(Message::Text(
                serde_json::to_string(&request).unwrap().into(),
            ))
            .await
            .unwrap();
        assert_eq!(
            next_device(&mut worker).await,
            DeviceFrame::ScreenGeometryApplied {
                id: 41,
                error: None,
            },
            "the acknowledgement follows the applied tier"
        );
        drop(worker);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");

        // A Local daemon has no Hosted desktop to resize, so it refuses rather
        // than touching the host's display.
        let (mut local, local_server) =
            connect_with_worker(Arc::clone(&processes), config, false).await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut local).await else {
            panic!("the first frame announces the background sessions");
        };
        let request = HostFrame::SetScreenGeometry {
            id: 42,
            geometry: ScreenGeometry::Hd,
        };
        local
            .send(Message::Text(
                serde_json::to_string(&request).unwrap().into(),
            ))
            .await
            .unwrap();
        match next_device(&mut local).await {
            DeviceFrame::ScreenGeometryApplied {
                id: 42,
                error: Some(message),
            } => assert!(
                message.contains("only a Hosted Computer"),
                "the Local refusal names the reason: {message}"
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
        drop(local);
        let _ = tokio::time::timeout(Duration::from_secs(10), local_server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_disconnect_ends_run_bound_sessions_keeps_background_ones_and_announces_them_again() {
        let workspace_dir = tempfile::tempdir().expect("a temporary directory");
        let config = test_config(workspace_dir.path().to_path_buf());
        let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
        let bot = neha::id::Id::new().to_string();
        let (mut client, server) = connect_with(Arc::clone(&processes), config.clone()).await;

        // The first frame of every connection is the synchronization list.
        let DeviceFrame::ProcessSync { sessions } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        assert!(sessions.is_empty());

        for (id, run, background) in [(1, "run-1", false), (2, "run-1", true)] {
            let frame = serde_json::to_string(&start(&bot, id, run, background)).expect("a frame");
            client
                .send(Message::Text(frame.into()))
                .await
                .expect("the start is sent");
            let answer = next_device(&mut client).await;
            let DeviceFrame::Result { output, .. } = answer else {
                panic!("the start failed: {answer:?}");
            };
            let reply: ProcessReply = serde_json::from_str(&output.text).expect("a reply");
            assert!(!reply.exited, "the session keeps running");
        }
        let background = processes.background_processes();
        assert_eq!(background.len(), 1);
        let background_id = background[0].session.clone();

        // The Space goes away: the channel ends, and with it the Run-bound
        // session, while the background one keeps running.
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        assert!(
            processes
                .list(neha_computer::local::ProcessOwner {
                    bot: &bot,
                    run: "run-1",
                })
                .await
                .sessions
                .is_empty(),
            "the Run-bound session died with the channel"
        );
        // The background command exits while no channel reads its events.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let ended = processes
                .background_processes()
                .first()
                .is_some_and(|session| session.exited);
            assert!(
                ended || tokio::time::Instant::now() < deadline,
                "the background session exits while offline"
            );
            if ended {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(processes.sync_sessions()[0].exit_code, Some(5));

        // A reconnect announces the survivor (metadata and cursors) before it
        // replays the exit event that happened while nothing was attached.
        // The reconnect reuses the same manager the daemon owns.
        let (mut client, server) = connect_with(Arc::clone(&processes), config.clone()).await;
        let DeviceFrame::ProcessSync { sessions } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session, background_id);
        assert_eq!(sessions[0].owner_key, "owner-1");
        assert!(!sessions[0].running);
        assert_eq!(sessions[0].exit_code, Some(5));
        assert!(
            sessions[0].has_pending_exit_event,
            "the sync promises the exit it is about to replay"
        );
        // The offline queue keeps background exits only: the Run-bound
        // session's tree was ended by the disconnect, but its notice has no
        // reader on the next connection, so the background session's own exit
        // is what the replay must carry.
        let mut replayed = None;
        for _ in 0..4 {
            let DeviceFrame::ProcessEnded {
                session,
                owner_key,
                exit_code,
                ..
            } = next_device(&mut client).await
            else {
                panic!("the offline exit event is replayed");
            };
            if session == background_id {
                replayed = Some((owner_key, exit_code));
                break;
            }
        }
        let (owner_key, exit_code) = replayed.expect("the background session's exit is replayed");
        assert_eq!(owner_key.as_deref(), Some("owner-1"));
        assert_eq!(exit_code, Some(5));

        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the second channel ends")
            .expect("the second channel task ends");
        assert_eq!(processes.shutdown_and_wait().await, 0);
    }

    /// A teardown that landed before the forwarding task's first poll must
    /// still requeue the events it finds; otherwise a dying socket's live
    /// answer queue swallows them and the reconnect never sees the watch.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_forwarder_stopped_before_its_first_poll_requeues_events() {
        let workspace = tempfile::tempdir().expect("a temporary directory");
        let runtime =
            neha_computer::local::LocalRuntime::new(workspace.path()).expect("a managed runtime");
        let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
        let bot = neha::id::Id::new().to_string();
        let events = processes.attach_events();
        processes
            .start_now(
                &runtime,
                neha_computer::local::ProcessStartRequest {
                    bot: &bot,
                    run: "run-1",
                    command: "sleep 5",
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: true,
                    owner_key: Some("owner-1"),
                    label: Some("watch target"),
                    notify_on_exit: true,
                    watch: Some(neha_computer::local::WatchRequest {
                        idle: Duration::from_millis(20),
                        max_wait: Duration::from_millis(40),
                    }),
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        tokio::time::sleep(Duration::from_millis(200)).await;

        // The answer queue is alive, but the channel was already stopped. The
        // event must not enter that queue.
        let (answers, mut frames) = tokio::sync::mpsc::channel(8);
        let (stop, _stop_receiver) = tokio::sync::watch::channel(true);
        let forwarder = super::spawn_event_forwarder(
            events,
            Arc::clone(&processes),
            answers,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stop,
        );
        tokio::time::timeout(Duration::from_secs(10), forwarder)
            .await
            .expect("the forwarder ends")
            .expect("the forwarder task ends");
        assert!(
            frames.try_recv().is_err(),
            "an event never reaches a channel that already stopped"
        );

        let mut replay = processes.attach_events();
        let event = tokio::time::timeout(Duration::from_secs(10), replay.recv())
            .await
            .expect("the requeued event arrives")
            .expect("the replay channel is open");
        assert!(
            matches!(event, neha_computer::local::SessionEvent::WatchFired(_)),
            "the fired watch is replayed: {event:?}"
        );
        assert_eq!(processes.shutdown_and_wait().await, 0);
    }

    /// A channel whose answer queue breaks must hand the events it already
    /// took back to the manager: a reconnect replays the fired watch and the
    /// exit instead of losing them with the socket.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_broken_answer_queue_keeps_the_events_for_the_next_connection() {
        let workspace = tempfile::tempdir().expect("a temporary directory");
        let runtime =
            neha_computer::local::LocalRuntime::new(workspace.path()).expect("a managed runtime");
        let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
        let bot = neha::id::Id::new().to_string();
        // A channel attaches, and its answer queue is already gone: every
        // forwarded frame fails.
        let events = processes.attach_events();
        let (answers, receiver) = tokio::sync::mpsc::channel(8);
        drop(receiver);
        let (stop, _stop_receiver) = tokio::sync::watch::channel(false);
        let forwarder = super::spawn_event_forwarder(
            events,
            Arc::clone(&processes),
            answers,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stop,
        );
        // A watch fires while the process keeps running, then the process
        // exits; both events must survive the broken channel. Gate the exit
        // behind a marker file created only after the forwarder exits on the
        // fired watch, so the exit can never overtake the watch under load.
        let gate = workspace.path().join("exit-now");
        let command = format!("while [ ! -f '{}' ]; do sleep 0.01; done", gate.display());
        let started = processes
            .start_now(
                &runtime,
                neha_computer::local::ProcessStartRequest {
                    bot: &bot,
                    run: "run-1",
                    command: &command,
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: true,
                    owner_key: Some("owner-1"),
                    label: None,
                    notify_on_exit: true,
                    watch: Some(neha_computer::local::WatchRequest {
                        idle: Duration::from_millis(50),
                        max_wait: Duration::from_millis(100),
                    }),
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        tokio::time::timeout(Duration::from_secs(10), forwarder)
            .await
            .expect("the forwarder gives up on the broken queue")
            .expect("the forwarder task ends");
        // Now release the process so it exits while offline: that event waits too.
        std::fs::write(&gate, b"go").expect("the exit gate file");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !processes
            .background_processes()
            .iter()
            .any(|info| info.session == started.session && info.exited)
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session exits while offline"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The next connection learns that the exit it must wait for follows.
        assert!(
            processes.sync_sessions()[0].has_pending_exit_event,
            "the buffered exit is announced"
        );
        // Reconnecting replays both events: the watch first, then the exit.
        let mut replayed = processes.attach_events();
        let mut kinds = Vec::new();
        for _ in 0..2 {
            let event = tokio::time::timeout(Duration::from_secs(10), replayed.recv())
                .await
                .expect("a buffered event replays")
                .expect("the channel stays open");
            kinds.push(match event {
                neha_computer::local::SessionEvent::Ended(_) => "ended",
                neha_computer::local::SessionEvent::WatchFired(_) => "watch",
            });
        }
        assert!(
            kinds.contains(&"watch"),
            "the fired watch survived: {kinds:?}"
        );
        assert!(kinds.contains(&"ended"), "the exit survived: {kinds:?}");
        assert_eq!(processes.shutdown_and_wait().await, 0);
    }

    /// A scripted screen input: text types one character at a time and waits
    /// for a permit after each one, so a test controls exactly how long a
    /// submission is in flight.
    struct ScriptedInput {
        typed: Mutex<Vec<char>>,
        received: Mutex<Vec<ControlEvent>>,
        released: Mutex<Vec<ControlEvent>>,
        progress: tokio::sync::mpsc::UnboundedSender<char>,
        permits: Mutex<tokio::sync::mpsc::UnboundedReceiver<()>>,
        received_notice: tokio::sync::mpsc::UnboundedSender<ControlEvent>,
        released_notice: tokio::sync::mpsc::UnboundedSender<Vec<ControlEvent>>,
        failure: Mutex<Option<InjectError>>,
    }

    impl super::ScreenInput for ScriptedInput {
        fn inject(
            &self,
            _bot: &str,
            event: &ControlEvent,
            cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            if let Some(failure) = self.failure.lock().unwrap().take() {
                return Err(failure);
            }
            if let ControlEvent::Text { text } = event {
                let mut typed_any = false;
                for character in text.chars() {
                    if cancel.is_cancelled() {
                        break;
                    }
                    self.typed.lock().unwrap().push(character);
                    typed_any = true;
                    let _ = self.progress.send(character);
                    if self.permits.lock().unwrap().blocking_recv().is_none() {
                        break;
                    }
                }
                return Ok(if typed_any || !cancel.is_cancelled() {
                    InjectOutcome::Applied
                } else {
                    InjectOutcome::Cancelled
                });
            }
            self.received.lock().unwrap().push(event.clone());
            let _ = self.received_notice.send(event.clone());
            Ok(InjectOutcome::Applied)
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            let releases = held.releases();
            self.released.lock().unwrap().extend(releases.clone());
            let _ = self.released_notice.send(releases.clone());
            releases
        }
    }

    /// Sends one host frame on a test channel client.
    async fn send_host(
        client: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        frame: &HostFrame,
    ) {
        client
            .send(Message::Text(serde_json::to_string(frame).unwrap().into()))
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slow_text_does_not_hold_ping_and_control_release_aborts_the_rest() {
        let workspace_dir = tempfile::tempdir().expect("a temporary directory");
        let config = test_config(workspace_dir.path().to_path_buf());
        let processes = Arc::new(ProcessManager::with_scope("test-computer-slow-input"));
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<char>();
        let (permit_tx, permit_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (received_tx, _received_rx) = tokio::sync::mpsc::unbounded_channel::<ControlEvent>();
        let (released_tx, mut released_rx) =
            tokio::sync::mpsc::unbounded_channel::<Vec<ControlEvent>>();
        let input = Arc::new(ScriptedInput {
            typed: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
            released: Mutex::new(Vec::new()),
            progress: progress_tx,
            permits: Mutex::new(permit_rx),
            received_notice: received_tx,
            released_notice: released_tx,
            failure: Mutex::new(None),
        });
        let (mut client, server) = connect_with_input(
            Arc::clone(&processes),
            config,
            false,
            true,
            Some(input.clone()),
            None,
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        for frame in [
            HostFrame::ControlMode {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: true,
                held: true,
                generation: 1,
            },
            HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            },
            HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Text {
                    text: "abcdefgh".to_owned(),
                },
            },
        ] {
            send_host(&mut client, &frame).await;
        }
        // The first character is typed; the scripted loop now waits for a
        // permit before the second.
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), progress_rx.recv())
                .await
                .expect("a character types"),
            Some('a')
        );
        // Ping is answered by the reader while the submission is still in
        // flight on the blocking worker.
        send_host(&mut client, &HostFrame::Ping).await;
        let pong = tokio::time::timeout(Duration::from_secs(2), next_device(&mut client))
            .await
            .expect("Ping is answered while text is still typing");
        assert_eq!(pong, DeviceFrame::Pong);
        assert_eq!(
            input.typed.lock().unwrap().as_slice(),
            &['a'],
            "the text is still paused while Ping was answered"
        );

        // Release control. A Ping round-trip after the notice proves the
        // reader already cancelled the session before the scripted loop is
        // woken; it must stop instead of typing the rest.
        send_host(
            &mut client,
            &HostFrame::ControlMode {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: false,
                held: false,
                generation: 2,
            },
        )
        .await;
        send_host(&mut client, &HostFrame::Ping).await;
        assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);
        permit_tx.send(()).expect("the typing loop is woken");
        let released = tokio::time::timeout(Duration::from_secs(5), released_rx.recv())
            .await
            .expect("the held key is released")
            .expect("the release arrives");
        assert_eq!(
            released,
            [ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }]
        );
        assert_eq!(
            input.typed.lock().unwrap().as_slice(),
            &['a'],
            "no character typed after control ended"
        );

        // The route ended: a later control event is not injected.
        let before = input.received.lock().unwrap().len();
        send_host(
            &mut client,
            &HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Pointer { x: 1, y: 1 },
            },
        )
        .await;
        send_host(&mut client, &HostFrame::Ping).await;
        assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);
        assert_eq!(
            input.received.lock().unwrap().len(),
            before,
            "a released session injects nothing more"
        );
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unsupported_event_keeps_the_route_while_a_protected_target_releases_held_input() {
        let workspace_dir = tempfile::tempdir().expect("a temporary directory");
        let config = test_config(workspace_dir.path().to_path_buf());
        let processes = Arc::new(ProcessManager::with_scope("test-computer-protected-input"));
        let (progress_tx, _progress_rx) = tokio::sync::mpsc::unbounded_channel::<char>();
        let (_permit_tx, permit_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (received_tx, mut received_rx) = tokio::sync::mpsc::unbounded_channel::<ControlEvent>();
        let (released_tx, mut released_rx) =
            tokio::sync::mpsc::unbounded_channel::<Vec<ControlEvent>>();
        let input = Arc::new(ScriptedInput {
            typed: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
            released: Mutex::new(Vec::new()),
            progress: progress_tx,
            permits: Mutex::new(permit_rx),
            received_notice: received_tx,
            released_notice: released_tx,
            failure: Mutex::new(None),
        });
        let (mut client, server) =
            connect_with_input(processes, config, false, true, Some(input.clone()), None).await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        send_host(
            &mut client,
            &HostFrame::ControlMode {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: true,
                held: true,
                generation: 1,
            },
        )
        .await;
        send_host(&mut client, &HostFrame::Ping).await;
        assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);

        // One unsupported event is rejected without ending the session.
        *input.failure.lock().unwrap() = Some(InjectError::Unsupported(
            "the display's keyboard map does not support this text".to_owned(),
        ));
        send_host(
            &mut client,
            &HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Text {
                    text: "你好".to_owned(),
                },
            },
        )
        .await;
        match next_device(&mut client).await {
            DeviceFrame::ControlRejected { session, reason } => {
                assert_eq!(session, "s1");
                assert_eq!(
                    reason,
                    "the display's keyboard map does not support this text"
                );
            }
            other => panic!("expected a rejected event, got {other:?}"),
        }

        // A key press reaches the desktop and is recorded as held.
        send_host(
            &mut client,
            &HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            },
        )
        .await;
        let injected = tokio::time::timeout(Duration::from_secs(5), received_rx.recv())
            .await
            .expect("the key is injected")
            .expect("the event is reported");
        assert_eq!(
            injected,
            ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            }
        );

        // A protected target ends the route, releases the held key, and tells
        // the Space.
        *input.failure.lock().unwrap() = Some(InjectError::Protected(
            "the input target does not identify its owning process".to_owned(),
        ));
        send_host(
            &mut client,
            &HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Pointer { x: 5, y: 5 },
            },
        )
        .await;
        match next_device(&mut client).await {
            DeviceFrame::ScreenFailed { session, reason } => {
                assert_eq!(session, "s1");
                assert!(reason.contains("owning process"), "{reason}");
            }
            other => panic!("expected a screen failure, got {other:?}"),
        }
        let released = tokio::time::timeout(Duration::from_secs(5), released_rx.recv())
            .await
            .expect("the held key is released")
            .expect("the release arrives");
        assert_eq!(
            released,
            [ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }]
        );

        // The ended route injects nothing further.
        let before = input.received.lock().unwrap().len();
        send_host(
            &mut client,
            &HostFrame::Control {
                session: "s1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Pointer { x: 6, y: 6 },
            },
        )
        .await;
        send_host(&mut client, &HostFrame::Ping).await;
        assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);
        assert_eq!(input.received.lock().unwrap().len(), before);
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_resize_refusal_reaches_the_space_before_the_channel_closes() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("a temporary root");
        let idle = root.path().join("idle.sh");
        std::fs::write(&idle, "#!/bin/sh\nsleep 60\n").expect("the script is written");
        std::fs::set_permissions(&idle, std::fs::Permissions::from_mode(0o755))
            .expect("the script is executable");
        let displays = crate::screen::tests::TestDisplays::new(2);
        let desktops = Arc::new(
            Desktops::new_with_ready(
                root.path(),
                DesktopSettings {
                    server: idle.to_string_lossy().into_owned(),
                    window_manager: idle.to_string_lossy().into_owned(),
                    browser: idle.to_string_lossy().into_owned(),
                    ibus: None,
                    displays: displays.range(),
                    ready_limit: Duration::from_millis(300),
                    ..DesktopSettings::default()
                },
                Arc::new(|_, _| true),
            )
            .with_resize_for_test(|_, _, _| {
                Err(ScreenError::ResizeUncertain(
                    "the X server refused and could not be restored".to_owned(),
                ))
            }),
        );
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let config = test_config(root.path().join("workspace"));
        std::fs::create_dir_all(&config.workspace).expect("the workspace exists");
        let processes = Arc::new(ProcessManager::with_scope("test-computer-resize-flush"));
        let (mut client, server) = connect_with_input(
            processes,
            config,
            true,
            false,
            None,
            Some(Arc::clone(&desktops)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        send_host(
            &mut client,
            &HostFrame::SetScreenGeometry {
                id: 7,
                geometry: ScreenGeometry::Hd,
            },
        )
        .await;
        match next_device(&mut client).await {
            DeviceFrame::ScreenGeometryApplied { id, error } => {
                assert_eq!(id, 7);
                let error = error.expect("the refusal carries its reason");
                assert!(error.contains("could not be restored"), "{error}");
            }
            other => panic!("expected the flushed refusal, got {other:?}"),
        }
        // The answer was flushed before the reader closed the channel, so the
        // Space reads the real refusal instead of a dropped connection.
        let outcome = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends after flushing")
            .expect("the channel task ends");
        let error = outcome.expect_err("the failed resize restarts the channel");
        assert!(
            error.to_string().contains("screen size change failed"),
            "the control worker's failure must not be masked by the channel stop: {error}"
        );
        desktops.shutdown().await;
    }

    /// A screen action must wait for the geometry change the Space sent on
    /// reconnect: the action worker never runs ahead of the control worker.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restated_screen_size_applies_before_the_next_action() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("a temporary root");
        let idle = root.path().join("idle.sh");
        std::fs::write(&idle, "#!/bin/sh\nsleep 60\n").expect("the script is written");
        std::fs::set_permissions(&idle, std::fs::Permissions::from_mode(0o755))
            .expect("the script is executable");
        let displays = crate::screen::tests::TestDisplays::new(2);
        let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
        let resize_gate = Arc::clone(&gate);
        let desktops = Arc::new(
            Desktops::new_with_ready(
                root.path(),
                DesktopSettings {
                    server: idle.to_string_lossy().into_owned(),
                    window_manager: idle.to_string_lossy().into_owned(),
                    browser: idle.to_string_lossy().into_owned(),
                    ibus: None,
                    displays: displays.range(),
                    ready_limit: Duration::from_millis(300),
                    ..DesktopSettings::default()
                },
                Arc::new(|_, _| true),
            )
            .with_resize_for_test(move |_, _, _| {
                let (lock, condvar) = &*resize_gate;
                let mut state = lock.lock().expect("the resize gate lock");
                state.0 = true;
                condvar.notify_all();
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while !state.1 {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    state = condvar
                        .wait_timeout(state, remaining)
                        .expect("the resize gate wait")
                        .0;
                }
                Ok(())
            }),
        );
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let config = test_config(root.path().join("workspace"));
        let bot = neha::id::Id::new().to_string();
        let folder = config.workspace.join(&bot);
        std::fs::create_dir_all(&folder).expect("the bot folder exists");
        std::fs::write(folder.join("marker.txt"), "marker").expect("the marker is written");
        let processes = Arc::new(ProcessManager::with_scope("test-computer-resize-barrier"));
        let (mut client, server) = connect_with_input(
            processes,
            config,
            true,
            false,
            None,
            Some(Arc::clone(&desktops)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        send_host(
            &mut client,
            &HostFrame::ScreenGeometry {
                geometry: ScreenGeometry::Hd,
            },
        )
        .await;
        send_host(
            &mut client,
            &HostFrame::Read {
                id: 5,
                bot,
                bot_folder: None,
                path: "marker.txt".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),

                workspace: None,
            },
        )
        .await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let entered = {
                let (lock, _) = &*gate;
                lock.lock().expect("the resize gate lock").0
            };
            if entered {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the control worker entered the resize"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // While the resize is blocked the action must not run.
        let early =
            tokio::time::timeout(Duration::from_millis(200), next_device(&mut client)).await;
        assert!(
            early.is_err(),
            "the action answered before the restated screen size applied"
        );
        {
            let (lock, condvar) = &*gate;
            lock.lock().expect("the resize gate lock").1 = true;
            condvar.notify_all();
        }
        match next_device(&mut client).await {
            DeviceFrame::Bytes { id, bytes } => {
                assert_eq!(id, 5);
                assert_eq!(
                    super::decode_bytes(&bytes).expect("the file bytes decode"),
                    b"marker"
                );
            }
            other => panic!("expected the read result, got {other:?}"),
        }
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        desktops.shutdown().await;
    }

    /// A failed reconnect resize ends the channel with the control worker's
    /// real error instead of the stop the failure caused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_restated_screen_size_reports_its_own_error() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("a temporary root");
        let idle = root.path().join("idle.sh");
        std::fs::write(&idle, "#!/bin/sh\nsleep 60\n").expect("the script is written");
        std::fs::set_permissions(&idle, std::fs::Permissions::from_mode(0o755))
            .expect("the script is executable");
        let displays = crate::screen::tests::TestDisplays::new(2);
        let desktops = Arc::new(
            Desktops::new_with_ready(
                root.path(),
                DesktopSettings {
                    server: idle.to_string_lossy().into_owned(),
                    window_manager: idle.to_string_lossy().into_owned(),
                    browser: idle.to_string_lossy().into_owned(),
                    ibus: None,
                    displays: displays.range(),
                    ready_limit: Duration::from_millis(300),
                    ..DesktopSettings::default()
                },
                Arc::new(|_, _| true),
            )
            .with_resize_for_test(|_, _, _| {
                Err(ScreenError::Resize("the X server refused it".to_owned()))
            }),
        );
        desktops.ensure("bot-1").await.expect("the desktop starts");
        let config = test_config(root.path().join("workspace"));
        std::fs::create_dir_all(&config.workspace).expect("the workspace exists");
        let processes = Arc::new(ProcessManager::with_scope("test-computer-resize-reconnect"));
        let (mut client, server) = connect_with_input(
            processes,
            config,
            true,
            false,
            None,
            Some(Arc::clone(&desktops)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        send_host(
            &mut client,
            &HostFrame::ScreenGeometry {
                geometry: ScreenGeometry::Hd,
            },
        )
        .await;
        let outcome = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        let error = outcome.expect_err("the failed resize restarts the channel");
        assert!(
            error
                .to_string()
                .contains("could not be applied on reconnect"),
            "the control worker's failure must not be masked by the channel stop: {error}"
        );
        desktops.shutdown().await;
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_disconnect_stops_computer_mcp_tasks_and_their_servers() {
        #[allow(unsafe_code)]
        fn dead(pid: i32) -> bool {
            // SAFETY: signal 0 checks whether the pid exists without sending
            // a signal; a negative answer is the expected ESRCH after kill.
            unsafe { libc::kill(pid, 0) != 0 }
        }

        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("fake_mcp.py");
        std::fs::write(
            &script,
            r#"import json, os, sys, time
pid_file = os.environ.get("FAKE_PID_FILE")
def write_atomic(path, text):
    tmp = f"{path}.tmp.{os.getpid()}"
    with open(tmp, "w") as handle:
        handle.write(text)
    os.replace(tmp, path)
if pid_file:
    write_atomic(pid_file, str(os.getpid()))
marker = os.environ.get("FAKE_MARKER_FILE")
def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "slow", "description": "Wait.", "inputSchema": {"type": "object"}}]}})
    elif method == "tools/call":
        if marker:
            write_atomic(marker, str(os.getpid()))
        time.sleep(30)
        send({"jsonrpc": "2.0", "id": mid, "result": {"content": [], "isError": False}})
"#,
        )
        .unwrap();
        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "FAKE_PID_FILE".to_owned(),
            directory.path().join("pid").to_string_lossy().into_owned(),
        );
        env.insert(
            "FAKE_MARKER_FILE".to_owned(),
            directory
                .path()
                .join("marker")
                .to_string_lossy()
                .into_owned(),
        );
        let host = Arc::new(McpHost::from_config(
            directory.path(),
            neha_computer::local::mcp::McpConfig {
                servers: std::collections::BTreeMap::from([(
                    "fake".to_owned(),
                    neha_computer::local::mcp::ServerConfig {
                        command: "python3".to_owned(),
                        args: vec![script.to_string_lossy().into_owned()],
                        env,
                        cwd: None,
                        idle_timeout_secs: Some(60),
                        startup_timeout_secs: None,
                        call_timeout_secs: None,
                    },
                )]),
            },
        ));
        let config = test_config(directory.path().join("workspace"));
        std::fs::create_dir_all(&config.workspace).unwrap();
        let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-disconnect"));
        let (mut client, server) = connect_with_input_mcp(
            Arc::clone(&processes),
            config,
            false,
            false,
            None,
            None,
            Some(Arc::clone(&host)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        let call = HostFrame::McpCall {
            id: 77,
            bot: "b1".to_owned(),
            server: "fake".to_owned(),
            tool: "slow".to_owned(),
            arguments: serde_json::json!({}),
        };
        client
            .send(Message::Text(serde_json::to_string(&call).unwrap().into()))
            .await
            .unwrap();
        let marker = directory.path().join("marker");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let pid: i32 = loop {
            if let Ok(raw) = std::fs::read_to_string(&marker)
                && let Ok(pid) = raw.trim().parse::<i32>()
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the MCP call reached its server and wrote a valid pid"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        drop(client);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !dead(pid) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(dead(pid), "the MCP server process stopped with the channel");
        assert_eq!(host.servers()[0].state, McpServerState::Idle);
        let error = host
            .call(78, "fake", "slow", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(error.contains("shutting down"), "{error}");
        let (spawned, reaped) = host.task_counts_for_test();
        assert_eq!(spawned, 1);
        assert_eq!(reaped, spawned, "the aborted MCP task was reclaimed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn many_computer_mcp_requests_are_reaped_on_a_long_connection() {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("fake_list.py");
        std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}]}}), flush=True)
"#,
        )
        .unwrap();
        let host = Arc::new(McpHost::from_config(
            directory.path(),
            neha_computer::local::mcp::McpConfig {
                servers: std::collections::BTreeMap::from([(
                    "fake".to_owned(),
                    neha_computer::local::mcp::ServerConfig {
                        command: "python3".to_owned(),
                        args: vec![script.to_string_lossy().into_owned()],
                        env: std::collections::BTreeMap::new(),
                        cwd: None,
                        idle_timeout_secs: Some(60),
                        startup_timeout_secs: None,
                        call_timeout_secs: None,
                    },
                )]),
            },
        ));
        let config = test_config(directory.path().join("workspace"));
        std::fs::create_dir_all(&config.workspace).unwrap();
        let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-reap"));
        let (mut client, server) = connect_with_input_mcp(
            Arc::clone(&processes),
            config,
            false,
            false,
            None,
            None,
            Some(Arc::clone(&host)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        const REQUESTS: u64 = 20;
        for index in 0..REQUESTS {
            let id = 100 + index;
            let request = HostFrame::McpList {
                id,
                server: "fake".to_owned(),
                refresh: false,
            };
            client
                .send(Message::Text(
                    serde_json::to_string(&request).unwrap().into(),
                ))
                .await
                .unwrap();
            let DeviceFrame::McpTools {
                id: answered,
                server: answered_server,
                tools: Some(tools),
                error,
            } = next_device(&mut client).await
            else {
                panic!("expected the tool list for request {id}");
            };
            assert_eq!(answered, id);
            assert_eq!(answered_server, "fake");
            assert!(error.is_none());
            assert_eq!(tools.len(), 1);
        }
        // Give the reader a bounded chance to run its join_next branch; the
        // request tasks have already answered, so no I/O wait is involved.
        let (spawned, reaped) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let counts = host.task_counts_for_test();
                if counts.0 >= REQUESTS as usize && counts.0 == counts.1 {
                    return counts;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("completed MCP tasks are reaped while the connection stays open");
        assert_eq!(spawned, REQUESTS as usize);
        assert_eq!(
            reaped, spawned,
            "no completed task handle stays in the JoinSet"
        );
        drop(client);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        let (spawned, reaped) = host.task_counts_for_test();
        assert_eq!(reaped, spawned, "disconnect leaves no unjoined MCP tasks");
    }

    /// A Space that keeps asking for Computer MCP work gets an immediate
    /// refusal once the in-flight bound is reached, without waiting on a
    /// server that is already busy.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_computer_mcp_task_set_refuses_another_request() {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("slow_list.py");
        std::fs::write(
            &script,
            r#"import json, sys, time
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
    elif method == "tools/list":
        time.sleep(30)
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}]}}), flush=True)
"#,
        )
        .unwrap();
        let host = Arc::new(McpHost::from_config(
            directory.path(),
            neha_computer::local::mcp::McpConfig {
                servers: std::collections::BTreeMap::from([(
                    "fake".to_owned(),
                    neha_computer::local::mcp::ServerConfig {
                        command: "python3".to_owned(),
                        args: vec![script.to_string_lossy().into_owned()],
                        env: std::collections::BTreeMap::new(),
                        cwd: None,
                        idle_timeout_secs: Some(60),
                        startup_timeout_secs: None,
                        call_timeout_secs: None,
                    },
                )]),
            },
        ));
        let config = test_config(directory.path().join("workspace"));
        std::fs::create_dir_all(&config.workspace).unwrap();
        let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-bound"));
        let (mut client, server) = connect_with_input_mcp(
            Arc::clone(&processes),
            config,
            false,
            false,
            None,
            None,
            Some(Arc::clone(&host)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        let last = 100 + super::MAX_IN_FLIGHT_MCP_TASKS as u64;
        for id in 100..=last {
            let request = HostFrame::McpList {
                id,
                server: "fake".to_owned(),
                refresh: false,
            };
            client
                .send(Message::Text(
                    serde_json::to_string(&request).unwrap().into(),
                ))
                .await
                .unwrap();
        }
        // The requests stay in flight on the slow server; the one past the
        // bound is refused without waiting.
        let refusal = tokio::time::timeout(Duration::from_secs(10), async {
            match next_device(&mut client).await {
                DeviceFrame::McpTools {
                    id,
                    tools: None,
                    error: Some(error),
                    ..
                } if id == last => error,
                other => panic!("expected the refusal for {last}, got {other:?}"),
            }
        })
        .await
        .expect("the refusal arrives while the first requests wait");
        assert!(refusal.contains("in flight"), "{refusal}");
        assert_eq!(
            host.task_counts_for_test().0,
            super::MAX_IN_FLIGHT_MCP_TASKS,
            "only the admitted requests spawned tasks"
        );
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        let (spawned, reaped) = host.task_counts_for_test();
        assert_eq!(reaped, spawned, "disconnect leaves no unjoined MCP tasks");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn computer_mcp_config_round_trips_saves_and_pushes_the_inventory() {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("fake_list.py");
        std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}]}}), flush=True)
"#,
        )
        .unwrap();
        let initial = neha_computer::local::mcp::McpConfig {
            servers: std::collections::BTreeMap::from([(
                "fake".to_owned(),
                neha_computer::local::mcp::ServerConfig {
                    command: "python3".to_owned(),
                    args: vec![script.to_string_lossy().into_owned()],
                    env: std::collections::BTreeMap::from([(
                        "API_TOKEN".to_owned(),
                        "owner-local-value".to_owned(),
                    )]),
                    cwd: None,
                    idle_timeout_secs: Some(60),
                    startup_timeout_secs: Some(30),
                    call_timeout_secs: Some(120),
                },
            )]),
        };
        let host = Arc::new(McpHost::from_config(directory.path(), initial));
        let config = test_config(directory.path().join("workspace"));
        std::fs::create_dir_all(&config.workspace).unwrap();
        let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-config"));
        let (mut client, server) = connect_with_input_mcp(
            Arc::clone(&processes),
            config,
            false,
            false,
            None,
            None,
            Some(Arc::clone(&host)),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };

        send_host(&mut client, &HostFrame::McpConfigGet { id: 10 }).await;
        let DeviceFrame::McpConfig { id, servers, error } = next_device(&mut client).await else {
            panic!("expected the configuration answer");
        };
        assert_eq!(id, 10);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "fake");
        assert_eq!(
            servers[0].env.get("API_TOKEN").map(String::as_str),
            Some("owner-local-value"),
            "the owner reads the complete local table"
        );
        assert_eq!(servers[0].startup_timeout_secs, Some(30));
        assert_eq!(servers[0].call_timeout_secs, Some(120));

        // List the configured server so it is Running with a known tool count.
        send_host(
            &mut client,
            &HostFrame::McpList {
                id: 11,
                server: "fake".to_owned(),
                refresh: false,
            },
        )
        .await;
        let DeviceFrame::McpTools {
            id,
            tools: Some(tools),
            error: None,
            ..
        } = next_device(&mut client).await
        else {
            panic!("expected the tool list");
        };
        assert_eq!(id, 11);
        assert_eq!(tools.len(), 1);

        // Keep the running server and add a second idle one.
        let mut next = servers;
        let mut second = next[0].clone();
        second.name = "second".to_owned();
        second.startup_timeout_secs = None;
        second.call_timeout_secs = None;
        next.push(second);
        send_host(
            &mut client,
            &HostFrame::McpConfigSet {
                id: 12,
                servers: next.clone(),
            },
        )
        .await;
        let DeviceFrame::McpConfig {
            id,
            servers: saved,
            error,
        } = next_device(&mut client).await
        else {
            panic!("expected the replacement answer");
        };
        assert_eq!(id, 12);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(saved, next);
        let DeviceFrame::McpInventoryUpdated {
            servers: inventory,
            error,
        } = next_device(&mut client).await
        else {
            panic!("expected the inventory push after a successful save");
        };
        assert!(error.is_none(), "{error:?}");
        assert_eq!(inventory.len(), 2);
        let fake = inventory
            .iter()
            .find(|entry| entry.name == "fake")
            .expect("the unchanged server stays listed");
        assert_eq!(fake.state, McpServerState::Running);
        assert_eq!(fake.tool_count, Some(1));
        let second = inventory
            .iter()
            .find(|entry| entry.name == "second")
            .expect("the new server is listed");
        assert_eq!(second.state, McpServerState::Idle);
        let loaded = neha_computer::local::mcp::load_config(directory.path()).unwrap();
        assert_eq!(loaded.servers.len(), 2);
        assert_eq!(loaded.servers["fake"].startup_timeout_secs, Some(30));
        assert_eq!(loaded.servers["fake"].call_timeout_secs, Some(120));

        // A refused save answers an error with the current table and pushes no
        // inventory; the running server keeps serving.
        let mut broken = next.clone();
        broken[0].command = "   ".to_owned();
        send_host(
            &mut client,
            &HostFrame::McpConfigSet {
                id: 13,
                servers: broken,
            },
        )
        .await;
        let DeviceFrame::McpConfig {
            id,
            servers: current,
            error,
        } = next_device(&mut client).await
        else {
            panic!("expected the refused replacement answer");
        };
        assert_eq!(id, 13);
        assert!(
            error
                .as_deref()
                .is_some_and(|reason| reason.contains("needs a command")),
            "{error:?}"
        );
        assert_eq!(current, next, "the refused save leaves the current table");
        send_host(&mut client, &HostFrame::Ping).await;
        let frame = next_device(&mut client).await;
        assert!(
            matches!(frame, DeviceFrame::Pong),
            "a refused save pushes no inventory: {frame:?}"
        );
        send_host(
            &mut client,
            &HostFrame::McpList {
                id: 14,
                server: "fake".to_owned(),
                refresh: false,
            },
        )
        .await;
        let DeviceFrame::McpTools {
            id,
            tools: Some(tools),
            error,
            ..
        } = next_device(&mut client).await
        else {
            panic!("the running server still lists after a refused save");
        };
        assert_eq!(id, 14);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(tools.len(), 1);

        // Removing a server stops it and pushes the new inventory.
        let only_second: Vec<_> = next
            .into_iter()
            .filter(|entry| entry.name == "second")
            .collect();
        send_host(
            &mut client,
            &HostFrame::McpConfigSet {
                id: 15,
                servers: only_second.clone(),
            },
        )
        .await;
        let DeviceFrame::McpConfig {
            id,
            servers: saved,
            error,
        } = next_device(&mut client).await
        else {
            panic!("expected the removal answer");
        };
        assert_eq!(id, 15);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(saved, only_second);
        let DeviceFrame::McpInventoryUpdated {
            servers: inventory,
            error,
        } = next_device(&mut client).await
        else {
            panic!("expected the inventory push after the removal");
        };
        assert!(error.is_none(), "{error:?}");
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].name, "second");

        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        host.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remove_empty_bot_dir_removes_only_an_empty_safe_folder_under_the_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let empty_bot = workspace.join("empty-bot");
        std::fs::create_dir_all(&empty_bot).unwrap();
        let full_bot = workspace.join("full-bot");
        std::fs::create_dir_all(&full_bot).unwrap();
        std::fs::write(full_bot.join("notes.txt"), "keep").unwrap();
        let shared = workspace.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        #[cfg(unix)]
        let outside = directory.path().join("outside-bot");
        #[cfg(unix)]
        {
            std::fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, workspace.join("link-bot")).unwrap();
        }
        let config = test_config(workspace.clone());
        let processes = Arc::new(ProcessManager::with_scope("test-computer-bot-dir"));
        let (mut client, server) = connect_with_input_mcp(
            Arc::clone(&processes),
            config,
            false,
            false,
            None,
            None,
            None,
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        for workspace_dir in [
            "empty-bot",
            "full-bot",
            "shared",
            "missing-bot",
            "..",
            "../outside-bot",
            "sub/empty-bot",
            "/tmp/outside-bot",
            "",
        ] {
            send_host(
                &mut client,
                &HostFrame::RemoveEmptyBotDir {
                    workspace_dir: workspace_dir.to_owned(),
                },
            )
            .await;
        }
        #[cfg(unix)]
        send_host(
            &mut client,
            &HostFrame::RemoveEmptyBotDir {
                workspace_dir: "link-bot".to_owned(),
            },
        )
        .await;
        // The reader serves frames in order, so a Pong after the notices
        // means every notice was handled.
        send_host(&mut client, &HostFrame::Ping).await;
        assert!(matches!(next_device(&mut client).await, DeviceFrame::Pong));
        assert!(!empty_bot.exists(), "the empty Bot folder is removed");
        assert!(
            full_bot.join("notes.txt").exists(),
            "a non-empty folder is never touched"
        );
        assert!(shared.exists(), "the shared folder is never removed");
        assert!(workspace.exists(), "the workspace root stays");
        #[cfg(unix)]
        {
            assert!(
                workspace.join("link-bot").symlink_metadata().is_ok(),
                "a symlinked Bot folder is never removed"
            );
            assert!(
                outside.exists(),
                "the symlink target outside the workspace is never touched"
            );
        }
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    /// Builds a Local channel over one Workspace with a recording store.
    struct WorkspaceChannel {
        client: tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        server: tokio::task::JoinHandle<anyhow::Result<()>>,
        active_workspace: Arc<std::sync::RwLock<PathBuf>>,
        runtimes: Runtimes,
        store_calls: Arc<Mutex<Vec<PathBuf>>>,
        reject_store: Arc<AtomicBool>,
        check_reject: Arc<Mutex<Option<PathBuf>>>,
        limit_calls: Arc<Mutex<Vec<usize>>>,
        reject_limit: Arc<AtomicBool>,
        processes: Arc<ProcessManager>,
    }

    /// Serves one Local channel on a Workspace with hidden and denied roots.
    async fn workspace_channel(
        workspace: &Path,
        hidden: Vec<PathBuf>,
        denied: Vec<PathBuf>,
        runtimes: Runtimes,
        worker: bool,
    ) -> WorkspaceChannel {
        let store_calls = Arc::new(Mutex::new(Vec::new()));
        let reject_store = Arc::new(AtomicBool::new(false));
        let check_reject = Arc::new(Mutex::new(Option::<PathBuf>::None));
        let limit_calls = Arc::new(Mutex::new(Vec::new()));
        let reject_limit = Arc::new(AtomicBool::new(false));
        let store: super::super::WorkspaceStore = {
            let store_calls = Arc::clone(&store_calls);
            let reject_store = Arc::clone(&reject_store);
            let check_reject = Arc::clone(&check_reject);
            let limit_calls = Arc::clone(&limit_calls);
            let reject_limit = Arc::clone(&reject_limit);
            super::super::workspace_store_with_check(
                move |candidate: &Path| {
                    if let Some(prefix) =
                        check_reject.lock().expect("the check reject lock").clone()
                        && candidate.starts_with(&prefix)
                    {
                        return Err(format!(
                            "the working directory {} is inside another Space's working directory {}; give each Space its own --working-dir",
                            candidate.display(),
                            prefix.display()
                        ));
                    }
                    Ok(())
                },
                move |path: &Path| {
                    store_calls
                        .lock()
                        .expect("the store calls lock")
                        .push(path.to_path_buf());
                    if reject_store.load(Ordering::SeqCst) {
                        Err("another Space already uses that working directory".to_owned())
                    } else {
                        Ok(path.to_path_buf())
                    }
                },
                move |limit: usize| {
                    limit_calls
                        .lock()
                        .expect("the limit calls lock")
                        .push(limit);
                    if reject_limit.load(Ordering::SeqCst) {
                        Err("the saved pairing could not be updated".to_owned())
                    } else {
                        Ok(())
                    }
                },
            )
        };
        let active_workspace = Arc::new(std::sync::RwLock::new(workspace.to_path_buf()));
        let processes = Arc::new(ProcessManager::with_scope("test-computer-workspace"));
        let config = test_config(workspace.to_path_buf());
        let (mut client, server) = connect_with_state(
            Arc::clone(&processes),
            config,
            worker,
            false,
            None,
            None,
            None,
            hidden,
            denied,
            Arc::clone(&active_workspace),
            Arc::clone(&runtimes),
            Some(store),
        )
        .await;
        let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
            panic!("the first frame announces the background sessions");
        };
        WorkspaceChannel {
            client,
            server,
            active_workspace,
            runtimes,
            store_calls,
            reject_store,
            check_reject,
            limit_calls,
            reject_limit,
            processes,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_workspace_change_updates_the_served_directory_and_clears_idle_runtimes() {
        let root = tempfile::tempdir().unwrap();
        let old_workspace = root.path().join("old");
        let new_workspace = root.path().join("new");
        let bot = neha::id::Id::new().to_string();
        std::fs::create_dir_all(old_workspace.join(&bot)).unwrap();
        std::fs::write(old_workspace.join(&bot).join("marker.txt"), "old-marker").unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let old_runtime =
            crate::resident::machine_base(&old_workspace, &[], &[], &runtimes, &bot, None).unwrap();
        let mut channel =
            workspace_channel(&old_workspace, Vec::new(), Vec::new(), runtimes, false).await;
        assert_eq!(channel.runtimes.lock().unwrap().len(), 1);

        send_host(
            &mut channel.client,
            &HostFrame::SetWorkspace {
                id: 51,
                workspace: new_workspace.to_string_lossy().into_owned(),
            },
        )
        .await;
        let answer = next_device(&mut channel.client).await;
        let canonical = std::fs::canonicalize(&new_workspace).unwrap();
        assert_eq!(
            answer,
            DeviceFrame::WorkspaceUpdated {
                id: 51,
                workspace: Some(canonical.to_string_lossy().into_owned()),
                error: None,
            }
        );
        assert_eq!(
            channel.store_calls.lock().unwrap().as_slice(),
            std::slice::from_ref(&canonical),
            "the store persisted the canonical directory"
        );
        assert_eq!(
            *channel.active_workspace.read().unwrap(),
            canonical,
            "the active directory changed"
        );
        assert!(
            channel.runtimes.lock().unwrap().is_empty(),
            "idle runtimes for the old directory are cleared"
        );

        // A run already holding its runtime keeps working where it started.
        use crate::ComputerRuntime as _;
        assert_eq!(
            old_runtime.read_bytes("marker.txt").await.unwrap(),
            b"old-marker"
        );

        // A Run pinned to the old directory still runs there, and serving it
        // does not change the Computer's active directory.
        let old_canonical = std::fs::canonicalize(&old_workspace).unwrap();
        std::fs::create_dir_all(new_workspace.join(&bot)).unwrap();
        std::fs::write(new_workspace.join(&bot).join("marker.txt"), "new-marker").unwrap();
        send_host(
            &mut channel.client,
            &HostFrame::Action {
                id: 52,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                workspace: Some(old_canonical.to_string_lossy().into_owned()),
                action: neha_computer::channel::WireAction::ReadFile {
                    path: "marker.txt".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::Result {
                id: 52,
                status,
                output,
                ..
            } => {
                assert_eq!(status, crate::ActionStatus::Succeeded);
                assert!(
                    output.text.contains("old-marker"),
                    "the pinned Run reads its old directory: {:?}",
                    output.text
                );
            }
            other => panic!("the pinned action is answered: {other:?}"),
        }
        assert_eq!(
            *channel.active_workspace.read().unwrap(),
            canonical,
            "a pinned request does not change the active directory"
        );
        assert_eq!(
            channel.store_calls.lock().unwrap().len(),
            1,
            "a pinned request does not touch the saved pairing"
        );

        // A request with no pinned Workspace follows the new active directory.
        send_host(
            &mut channel.client,
            &HostFrame::Action {
                id: 53,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                workspace: None,
                action: neha_computer::channel::WireAction::ReadFile {
                    path: "marker.txt".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::Result {
                id: 53,
                status,
                output,
                ..
            } => {
                assert_eq!(status, crate::ActionStatus::Succeeded);
                assert!(
                    output.text.contains("new-marker"),
                    "the unpinned action reads the active directory: {:?}",
                    output.text
                );
            }
            other => panic!("the unpinned action is answered: {other:?}"),
        }

        // A request naming a directory that was never this Computer's
        // Workspace is refused without opening it.
        let stranger = root.path().join("stranger");
        std::fs::create_dir_all(stranger.join(&bot)).unwrap();
        std::fs::write(stranger.join(&bot).join("marker.txt"), "stranger-marker").unwrap();
        send_host(
            &mut channel.client,
            &HostFrame::Action {
                id: 54,
                bot,
                bot_folder: None,
                ensure_shared: false,
                workspace: Some(stranger.to_string_lossy().into_owned()),
                action: neha_computer::channel::WireAction::ReadFile {
                    path: "marker.txt".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::Failed { id: 54, message } => assert!(
                message.contains("not this Computer's active or previous working directory"),
                "{message}"
            ),
            other => panic!("an unknown pinned workspace is refused: {other:?}"),
        }
        assert_eq!(*channel.active_workspace.read().unwrap(), canonical);

        drop(channel.client);
        let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_background_limit_change_persists_and_applies_live() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let mut channel =
            workspace_channel(&workspace, Vec::new(), Vec::new(), runtimes, false).await;
        assert_eq!(
            channel.processes.max_background_per_computer(),
            neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
        );

        send_host(
            &mut channel.client,
            &HostFrame::SetMaxBackgroundProcesses { id: 61, limit: 25 },
        )
        .await;
        assert_eq!(
            next_device(&mut channel.client).await,
            DeviceFrame::MaxBackgroundProcessesUpdated {
                id: 61,
                limit: Some(25),
                error: None,
            }
        );
        assert_eq!(channel.limit_calls.lock().unwrap().as_slice(), &[25]);
        assert_eq!(channel.processes.max_background_per_computer(), 25);

        // A failed persistence leaves the live limit and the reply untouched.
        channel.reject_limit.store(true, Ordering::SeqCst);
        send_host(
            &mut channel.client,
            &HostFrame::SetMaxBackgroundProcesses { id: 62, limit: 30 },
        )
        .await;
        assert_eq!(
            next_device(&mut channel.client).await,
            DeviceFrame::MaxBackgroundProcessesUpdated {
                id: 62,
                limit: None,
                error: Some("the saved pairing could not be updated".to_owned()),
            }
        );
        assert_eq!(channel.limit_calls.lock().unwrap().as_slice(), &[25, 30]);
        assert_eq!(channel.processes.max_background_per_computer(), 25);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_workspace_change_leaves_the_active_directory_and_cache_untouched() {
        let root = tempfile::tempdir().unwrap();
        let old_workspace = root.path().join("old");
        let bot = neha::id::Id::new().to_string();
        std::fs::create_dir_all(old_workspace.join(&bot)).unwrap();
        let hidden = root.path().join("config");
        let denied = root.path().join("space-data");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::create_dir_all(&denied).unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        crate::resident::machine_base(&old_workspace, &[], &[], &runtimes, &bot, None).unwrap();
        let mut channel = workspace_channel(
            &old_workspace,
            vec![hidden.clone()],
            vec![denied.clone()],
            runtimes,
            false,
        )
        .await;

        let cases = [
            (
                "relative/workspace".to_owned(),
                "must be an absolute path",
                "a relative path is refused",
            ),
            (
                "/".to_owned(),
                "cannot be a root directory",
                "the filesystem root is refused",
            ),
            (
                root.path()
                    .join("..")
                    .join("escape")
                    .to_string_lossy()
                    .into_owned(),
                "cannot contain `..`",
                "a parent component is refused",
            ),
            (
                format!("{}/bad\u{7}name", root.path().display()),
                "cannot contain control characters",
                "a control character is refused",
            ),
            (
                hidden.join("nested").to_string_lossy().into_owned(),
                "inside the Computer's configuration directory",
                "a directory inside the configuration root is refused",
            ),
            (
                root.path().to_string_lossy().into_owned(),
                "contains the Computer's configuration directory",
                "a directory containing the configuration root is refused",
            ),
            (
                denied.join("nested").to_string_lossy().into_owned(),
                "inside the Computer's protected path",
                "a directory inside the Space data root is refused",
            ),
        ];
        for (index, (workspace, expected, label)) in cases.into_iter().enumerate() {
            let id = 60 + index as u64;
            send_host(
                &mut channel.client,
                &HostFrame::SetWorkspace { id, workspace },
            )
            .await;
            match next_device(&mut channel.client).await {
                DeviceFrame::WorkspaceUpdated {
                    id: answered,
                    workspace,
                    error: Some(message),
                } => {
                    assert_eq!(answered, id);
                    assert!(workspace.is_none(), "{label}");
                    assert!(message.contains(expected), "{label}: {message}");
                }
                other => panic!("{label}: expected a refusal, got {other:?}"),
            }
            assert_eq!(
                *channel.active_workspace.read().unwrap(),
                old_workspace,
                "{label}"
            );
            assert_eq!(channel.runtimes.lock().unwrap().len(), 1, "{label}");
            assert!(channel.store_calls.lock().unwrap().is_empty(), "{label}");
        }

        // A store refusal reaches the owner and leaves the Computer unchanged.
        channel.reject_store.store(true, Ordering::SeqCst);
        let rejected = root.path().join("rejected");
        send_host(
            &mut channel.client,
            &HostFrame::SetWorkspace {
                id: 90,
                workspace: rejected.to_string_lossy().into_owned(),
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::WorkspaceUpdated {
                id: 90,
                workspace: None,
                error: Some(message),
            } => assert_eq!(message, "another Space already uses that working directory"),
            other => panic!("expected the store refusal, got {other:?}"),
        }
        assert_eq!(
            *channel.active_workspace.read().unwrap(),
            old_workspace,
            "a refused store leaves the old directory active"
        );
        assert_eq!(channel.runtimes.lock().unwrap().len(), 1);

        // A request that pins a protected directory is refused without
        // creating it, changing the active directory, or touching the store.
        let store_calls_before = channel.store_calls.lock().unwrap().len();
        let leaked = hidden.join("nested");
        send_host(
            &mut channel.client,
            &HostFrame::Read {
                id: 92,
                bot: bot.clone(),
                bot_folder: None,
                workspace: Some(leaked.to_string_lossy().into_owned()),
                path: "marker.txt".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::Failed { id: 92, message } => assert!(
                message.contains("inside the Computer's configuration directory"),
                "{message}"
            ),
            other => panic!("a protected pinned workspace is refused: {other:?}"),
        }
        assert!(
            !leaked.exists(),
            "the refused pinned directory is not created"
        );
        assert_eq!(*channel.active_workspace.read().unwrap(), old_workspace);
        assert_eq!(channel.runtimes.lock().unwrap().len(), 1);
        assert_eq!(
            channel.store_calls.lock().unwrap().len(),
            store_calls_before,
            "serving a pinned request never rewrites the saved pairing"
        );

        // A directory that exists but refuses writes is not a usable Workspace.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            struct Restore(PathBuf);
            impl Drop for Restore {
                fn drop(&mut self) {
                    let _ =
                        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
                }
            }

            let readonly = root.path().join("read-only");
            std::fs::create_dir(&readonly).unwrap();
            std::fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o555)).unwrap();
            let restore = Restore(readonly.clone());
            let probe = readonly.join(format!("probe-{}", neha::id::Id::new()));
            let writable = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)
                .is_ok();
            if writable {
                let _ = std::fs::remove_file(&probe);
                // Running as root can write a 0555 directory; skip there.
            } else {
                let calls_before = channel.store_calls.lock().unwrap().len();
                send_host(
                    &mut channel.client,
                    &HostFrame::SetWorkspace {
                        id: 94,
                        workspace: readonly.to_string_lossy().into_owned(),
                    },
                )
                .await;
                match next_device(&mut channel.client).await {
                    DeviceFrame::WorkspaceUpdated {
                        id: 94,
                        workspace: None,
                        error: Some(message),
                    } => assert!(message.contains("is not writable"), "{message}"),
                    other => panic!("a read-only directory is refused: {other:?}"),
                }
                assert_eq!(*channel.active_workspace.read().unwrap(), old_workspace);
                assert_eq!(channel.runtimes.lock().unwrap().len(), 1);
                assert_eq!(
                    channel.store_calls.lock().unwrap().len(),
                    calls_before,
                    "a read-only directory is refused before the store"
                );
            }
            drop(restore);
        }

        // A worker cannot change its Workspace even when the path is usable.
        let worker_workspace = root.path().join("worker");
        let worker_runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let mut worker = workspace_channel(
            &worker_workspace,
            Vec::new(),
            Vec::new(),
            worker_runtimes,
            true,
        )
        .await;
        let target = root.path().join("worker-target");
        send_host(
            &mut worker.client,
            &HostFrame::SetWorkspace {
                id: 91,
                workspace: target.to_string_lossy().into_owned(),
            },
        )
        .await;
        match next_device(&mut worker.client).await {
            DeviceFrame::WorkspaceUpdated {
                id: 91,
                workspace: None,
                error: Some(message),
            } => assert!(
                message.contains("a Hosted Computer's workspace cannot be changed"),
                "{message}"
            ),
            other => panic!("expected the worker refusal, got {other:?}"),
        }
        assert_eq!(
            *worker.active_workspace.read().unwrap(),
            worker_workspace,
            "the worker keeps its Workspace"
        );
        assert!(worker.store_calls.lock().unwrap().is_empty());
        assert!(!target.exists(), "a refused change creates nothing");

        // A worker ignores no pinned Workspace either: its /workspace is fixed.
        send_host(
            &mut worker.client,
            &HostFrame::Read {
                id: 93,
                bot,
                bot_folder: None,
                workspace: Some(target.to_string_lossy().into_owned()),
                path: "marker.txt".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
            },
        )
        .await;
        match next_device(&mut worker.client).await {
            DeviceFrame::Failed { id: 93, message } => assert!(
                message.contains("a Hosted Computer's workspace cannot be changed"),
                "{message}"
            ),
            other => panic!("a worker refuses a pinned Workspace: {other:?}"),
        }
        assert!(!target.exists());

        drop(channel.client);
        let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
        drop(worker.client);
        let _ = tokio::time::timeout(Duration::from_secs(10), worker.server)
            .await
            .expect("the worker channel ends")
            .expect("the worker channel task ends");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cross_space_workspace_is_refused_before_creating_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("local");
        std::fs::create_dir_all(&workspace).unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let mut channel =
            workspace_channel(&workspace, Vec::new(), Vec::new(), runtimes, false).await;

        let other_space = root.path().join("other-space");
        std::fs::create_dir_all(&other_space).unwrap();
        *channel.check_reject.lock().unwrap() = Some(other_space.clone());
        let nested = other_space.join("nested");
        send_host(
            &mut channel.client,
            &HostFrame::SetWorkspace {
                id: 101,
                workspace: nested.to_string_lossy().into_owned(),
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::WorkspaceUpdated {
                id: 101,
                workspace: None,
                error: Some(message),
            } => assert!(
                message.contains("inside another Space's working directory"),
                "{message}"
            ),
            other => panic!("expected the cross-Space refusal, got {other:?}"),
        }
        assert!(
            !nested.exists(),
            "the cross-Space refusal leaves no empty directory inside the other Space"
        );
        assert_eq!(*channel.active_workspace.read().unwrap(), workspace);
        assert!(channel.runtimes.lock().unwrap().is_empty());
        assert!(
            channel.store_calls.lock().unwrap().is_empty(),
            "persist runs only after validation succeeds"
        );

        drop(channel.client);
        let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pinned_request_keeps_a_posix_trailing_space_and_a_previous_root() {
        let root = tempfile::tempdir().unwrap();
        let old_workspace = root.path().join("old ");
        let new_workspace = root.path().join("new");
        let bot = neha::id::Id::new().to_string();
        std::fs::create_dir_all(old_workspace.join(&bot)).unwrap();
        std::fs::write(old_workspace.join(&bot).join("marker.txt"), "old-marker").unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let mut channel =
            workspace_channel(&old_workspace, Vec::new(), Vec::new(), runtimes, false).await;

        send_host(
            &mut channel.client,
            &HostFrame::SetWorkspace {
                id: 111,
                workspace: new_workspace.to_string_lossy().into_owned(),
            },
        )
        .await;
        let answer = next_device(&mut channel.client).await;
        let canonical = std::fs::canonicalize(&new_workspace).unwrap();
        assert_eq!(
            answer,
            DeviceFrame::WorkspaceUpdated {
                id: 111,
                workspace: Some(canonical.to_string_lossy().into_owned()),
                error: None,
            }
        );

        // The pinned path names the previous root exactly, including its
        // trailing space; recorded normalization must not trim it.
        let pinned_old = old_workspace.to_string_lossy().into_owned();
        assert!(pinned_old.ends_with(' '), "fixture: {pinned_old:?}");
        send_host(
            &mut channel.client,
            &HostFrame::Action {
                id: 112,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                workspace: Some(pinned_old),
                action: neha_computer::channel::WireAction::ReadFile {
                    path: "marker.txt".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::Result {
                id: 112,
                status,
                output,
                ..
            } => {
                assert_eq!(status, crate::ActionStatus::Succeeded);
                assert!(
                    output.text.contains("old-marker"),
                    "the pinned previous root still runs: {:?}",
                    output.text
                );
            }
            other => panic!("the pinned previous root is served: {other:?}"),
        }

        let stranger = root.path().join("stranger");
        std::fs::create_dir_all(stranger.join(&bot)).unwrap();
        std::fs::write(stranger.join(&bot).join("marker.txt"), "stranger-marker").unwrap();
        send_host(
            &mut channel.client,
            &HostFrame::Action {
                id: 113,
                bot,
                bot_folder: None,
                ensure_shared: false,
                workspace: Some(stranger.to_string_lossy().into_owned()),
                action: neha_computer::channel::WireAction::ReadFile {
                    path: "marker.txt".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                working_dir_fallback: false,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,
            },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::Failed { id: 113, message } => assert!(
                message.contains("not this Computer's active or previous working directory"),
                "{message}"
            ),
            other => panic!("an unknown pinned workspace is refused: {other:?}"),
        }
        assert_eq!(*channel.active_workspace.read().unwrap(), canonical);
        assert_eq!(channel.store_calls.lock().unwrap().len(), 1);

        drop(channel.client);
        let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
            .await
            .expect("the channel ends")
            .expect("the channel task ends");
    }

    #[test]
    fn a_version_policy_close_names_its_refusal_reason() {
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

        let close = |code, reason: &'static str| CloseFrame {
            code,
            reason: reason.into(),
        };
        assert_eq!(
            super::close_version_rejection(&close(
                CloseCode::Policy,
                "this Computer's Neha is too old for this Space; update Neha on this computer, then reconnect",
            )),
            Some("version_mismatch")
        );
        assert_eq!(
            super::close_version_rejection(&close(
                CloseCode::Policy,
                "this Computer requires a newer Space",
            )),
            Some("space_outdated")
        );
        // A Space stop or a normal goodbye is not a version refusal.
        assert_eq!(
            super::close_version_rejection(&close(
                CloseCode::from(1012),
                "the Space is restarting",
            )),
            None
        );
        assert_eq!(
            super::close_version_rejection(&close(CloseCode::Normal, "going away")),
            None
        );
        // An arbitrary Policy (1008) close that does not mention version or
        // outdatedness must not be misclassified as a version refusal.
        assert_eq!(
            super::close_version_rejection(&close(CloseCode::Policy, "")),
            None
        );
        assert_eq!(
            super::close_version_rejection(&close(CloseCode::Policy, "rate limited")),
            None
        );
    }

    #[test]
    fn fallback_hello_capabilities_filter_to_the_negotiated_version() {
        let v28 = super::capabilities_for_version(28);
        assert!(v28.contains(&crate::COMPUTER_MCP_CAPABILITY.to_owned()));
        assert!(v28.contains(&crate::WORKSPACE_MANAGEMENT_CAPABILITY.to_owned()));
        assert!(v28.contains(&crate::APPEND_FILE_CAPABILITY.to_owned()));
        assert!(!v28.contains(&crate::REMOTE_UPDATE_CAPABILITY.to_owned()));
        assert!(!v28.contains(&crate::DOCUMENT_ENGINE_CAPABILITY.to_owned()));
        assert!(!v28.contains(&crate::CODING_CONVERSATION_CAPABILITY.to_owned()));
        assert!(!v28.contains(&crate::CODING_TRANSCRIPT_CAPABILITY.to_owned()));

        assert_eq!(
            super::capabilities_for_version(crate::CHANNEL_VERSION),
            crate::ChannelCapabilities::advertised()
        );
        assert!(
            super::capabilities_for_version(crate::CHANNEL_VERSION)
                .contains(&crate::CODING_TRANSCRIPT_CAPABILITY.to_owned())
        );
    }

    #[test]
    fn desktop_auto_install_greeting_fact_reports_only_desktop_managed_local_computers() {
        assert_eq!(
            super::desktop_auto_install_fact(false, true, Some("1")),
            Some(true)
        );
        assert_eq!(
            super::desktop_auto_install_fact(false, true, Some("0")),
            Some(false)
        );
        assert_eq!(
            super::desktop_auto_install_fact(false, true, Some("true")),
            Some(false)
        );
        assert_eq!(
            super::desktop_auto_install_fact(false, true, None),
            Some(false)
        );
        assert_eq!(
            super::desktop_auto_install_fact(false, false, Some("1")),
            None
        );
        assert_eq!(
            super::desktop_auto_install_fact(true, true, Some("1")),
            None
        );
    }

    #[tokio::test]
    async fn settle_disarms_rollback_on_welcome_and_clears_unrecoverable_missing_backup() {
        use crate::daemon::update_pending::{HANDSHAKE_WINDOW, PendingUpdate, now_ms};

        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("neha");
        std::fs::write(&current, b"new-binary").unwrap();
        let missing_backup = home.path().join("neha.prev");

        // An expired pending record whose backup file is missing cannot roll
        // back; after reporting Failed to the Space, the unrecoverable record
        // is cleared so future updates are not permanently blocked.
        let expired = PendingUpdate {
            request_id: "update-missing-backup".to_owned(),
            space_key: "https://space.example".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: missing_backup,
            ui_backup_path: None,
            started_at: Some(
                now_ms()
                    .saturating_sub(u64::try_from(HANDSHAKE_WINDOW.as_millis()).unwrap() + 1000),
            ),
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        expired.write(home.path()).unwrap();

        let handshake = super::UpdateHandshake::load(
            home.path().to_path_buf(),
            "https://space.example",
            &current,
        )
        .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let frame = ws.next().await.unwrap().unwrap();
            let Message::Text(text) = frame else {
                panic!("expected text frame");
            };
            serde_json::from_str::<DeviceFrame>(text.as_str()).unwrap()
        });
        let (mut client_ws, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .unwrap();
        let (_stop_tx, mut stopped) = tokio::sync::watch::channel(false);
        assert!(
            handshake
                .settle(
                    &mut client_ws,
                    &mut stopped,
                    true,
                    super::ChannelTimings::default().write_timeout,
                )
                .await
                .unwrap()
        );
        let reported = server.await.unwrap();
        assert!(matches!(
            reported,
            DeviceFrame::UpdateProgress {
                ref request_id,
                stage: neha::computer::UpdateStage::Failed,
                ..
            } if request_id == "update-missing-backup"
        ));
        assert_eq!(
            PendingUpdate::read(home.path()).unwrap(),
            None,
            "unrecoverable missing-backup record must be cleared after reporting Failed"
        );

        // Once Welcome triggers settle(), even if stopped interrupts the write,
        // rollback is disarmed so expire() will never roll back a healthy binary.
        let awaiting = PendingUpdate {
            request_id: "update-welcomed".to_owned(),
            space_key: "https://space.example".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: home.path().join("neha.prev"),
            ui_backup_path: None,
            started_at: None,
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        awaiting.write(home.path()).unwrap();
        let handshake = super::UpdateHandshake::load(
            home.path().to_path_buf(),
            "https://space.example",
            &current,
        )
        .unwrap();
        assert!(handshake.deadline().is_some());
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address2 = listener2.local_addr().unwrap();
        let _server2 = tokio::spawn(async move {
            let (stream, _) = listener2.accept().await.unwrap();
            let _ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let (mut client_ws2, _) = tokio_tungstenite::connect_async(format!("ws://{address2}"))
            .await
            .unwrap();
        let (stop_tx2, mut stopped2) = tokio::sync::watch::channel(true);
        let _ = &stop_tx2;
        assert!(
            !handshake
                .settle(
                    &mut client_ws2,
                    &mut stopped2,
                    true,
                    super::ChannelTimings::default().write_timeout,
                )
                .await
                .unwrap(),
            "stopped interrupts settle write cleanly"
        );
        assert!(
            handshake.deadline().is_none(),
            "rollback deadline must stay disarmed once Welcome arrived"
        );
        // expire() is now a no-op and does not attempt rollback.
        handshake.expire(&current);
        assert_eq!(std::fs::read(&current).unwrap(), b"new-binary");
    }

    async fn run_reader_with_initial_signals(
        workspace: &Path,
        stop_initial: bool,
        writer_failed: bool,
        fatal_initial: Option<String>,
    ) -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listening socket");
        let address = listener.local_addr().expect("a bound address");
        let client_task = tokio::spawn(async move {
            let (stream, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
                .await
                .expect("the test client connects");
            stream
        });
        let (server_stream, _) = listener.accept().await.expect("a test connection");
        let socket = tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(
            server_stream,
        ))
        .await
        .expect("the test channel upgrades");
        let _client = client_task.await.expect("the test client joined");
        let (_sink, stream) = socket.split();

        let config = test_config(workspace.to_path_buf());
        let (stop, _stop_rx) = tokio::sync::watch::channel(stop_initial);
        let (_fatal_tx, fatal_rx) = tokio::sync::watch::channel(fatal_initial);
        let (_geometry_tx, geometry_rx) = tokio::sync::watch::channel(0_u64);
        let (answers, _answers_rx) = tokio::sync::mpsc::channel(8);
        let (frames, _frames_rx) = tokio::sync::mpsc::channel(8);
        let (control_tx, _control_rx) = tokio::sync::mpsc::channel(8);
        let (flush, _flush_rx) = tokio::sync::mpsc::unbounded_channel();
        let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
        let shared = Arc::new(super::ChannelShared {
            config: config.clone(),
            hidden: Vec::new(),
            denied: Vec::new(),
            worker: false,
            outbound_bytes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            inbound_bytes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            cancels: Arc::new(super::CancelTracker::default()),
            screens: Arc::new(Mutex::new(HashMap::new())),
            controls: Arc::new(Mutex::new(super::ControlState::new(true))),
            draining: Arc::new(Mutex::new(Vec::new())),
            desktops: Arc::new(Desktops::new(
                config.workspace.clone(),
                DesktopSettings::default(),
            )),
            local_apps: Arc::new(crate::screen_backend::LocalApps::default()),
            activities: Arc::new(Mutex::new(HashMap::new())),
            desktop_starts: Arc::new(tokio::sync::Mutex::new(())),
            runtimes: Runtimes::default(),
            active_workspace: Arc::new(std::sync::RwLock::new(config.workspace.clone())),
            workspace_history: Arc::new(Mutex::new(HashSet::new())),
            workspace_store: None,
            work: Arc::new(super::super::work::WorkTracker::default()),
            local_control: false,
            current: Arc::new(Mutex::new(None)),
            processes: Arc::clone(&processes),
            process_tasks: Arc::new(super::super::process::ProcessTasks::default()),
            mcp: Arc::new(McpHost::from_config(
                PathBuf::new(),
                neha_computer::local::mcp::McpConfig::default(),
            )),
            stop,
            flush,
            writer_failed: Arc::new(AtomicBool::new(writer_failed)),
            frames: frames.clone(),
            space_channel_version: Some(super::CHANNEL_VERSION),
            timings: super::ChannelTimings::default(),
            computer_home: None,
            desktop_managed: false,
            desktop_inbound: None,
            desktop_power: super::DesktopPowerCell::default(),
        });

        let reader = super::spawn_reader(
            shared,
            answers,
            stream,
            frames,
            fatal_rx,
            control_tx,
            geometry_rx,
        );
        let outcome = tokio::time::timeout(Duration::from_secs(10), reader)
            .await
            .expect("the reader must finish promptly")
            .expect("the reader task must not panic");
        assert_eq!(processes.shutdown_and_wait().await, 0);
        outcome
    }

    #[tokio::test]
    async fn a_reader_stopped_or_failed_before_its_first_poll_ends_cleanly() {
        let workspace = tempfile::tempdir().expect("a temporary directory");

        // A daemon stop that landed before `spawn_reader` first polled must
        // end cleanly with `ChannelStopped` while the peer socket stays open.
        let stopped = run_reader_with_initial_signals(workspace.path(), true, false, None)
            .await
            .expect_err("a stopped reader ends with ChannelStopped");
        assert!(
            stopped.downcast_ref::<super::ChannelStopped>().is_some(),
            "expected ChannelStopped, got: {stopped:#}"
        );

        // If the writer failed and triggered that initial stop, the reader
        // must report the writer failure rather than a normal stop.
        let writer_failed = run_reader_with_initial_signals(workspace.path(), true, true, None)
            .await
            .expect_err("a writer failure ends the reader in error");
        assert!(
            writer_failed
                .downcast_ref::<super::ChannelStopped>()
                .is_none()
                && writer_failed
                    .to_string()
                    .contains("the channel writer failed"),
            "expected writer failure, got: {writer_failed:#}"
        );

        // A fatal control-queue error present before the first poll must also
        // surface immediately instead of waiting for a later change.
        let fatal = run_reader_with_initial_signals(
            workspace.path(),
            false,
            false,
            Some("screen control queue failed".to_owned()),
        )
        .await
        .expect_err("a pre-set fatal signal ends the reader in error");
        assert!(
            fatal.to_string().contains("screen control queue failed"),
            "expected fatal reason, got: {fatal:#}"
        );
    }
}

#[cfg(test)]
mod working_dir_tests {
    #[cfg(unix)]
    use std::path::PathBuf;
    use std::sync::Mutex;

    use neha::id::Id;

    use crate::daemon::test_support::{config, empty_runtimes, execute_frame};
    use crate::{ActionStatus, DeviceFrame, HostFrame};
    use neha_computer::channel::{AccessFrame, WireAction};

    #[cfg(unix)]
    struct RestorePermissions(PathBuf);

    #[cfg(unix)]
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(
                &self.0,
                std::os::unix::fs::PermissionsExt::from_mode(0o755),
            );
        }
    }

    /// Creates a configured directory under an unreadable parent. Returns the
    /// directory's path, a guard that restores the parent, and whether the
    /// running user can actually observe the permission denial.
    #[cfg(unix)]
    fn locked_folder(temp: &tempfile::TempDir) -> (String, RestorePermissions, bool) {
        use std::os::unix::fs::PermissionsExt;

        let parent = temp.path().join("locked");
        let child = parent.join("project");
        std::fs::create_dir_all(&child).unwrap();
        let restore = RestorePermissions(parent.clone());
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
        let inaccessible = std::fs::metadata(&child).is_err();
        (child.to_string_lossy().into_owned(), restore, inaccessible)
    }

    fn read_marker(bot: &str, working_dir: Option<String>, fallback: bool) -> HostFrame {
        HostFrame::Action {
            id: 1,
            bot: bot.to_owned(),
            bot_folder: None,
            ensure_shared: false,
            action: WireAction::ReadFile {
                path: "marker.txt".to_owned(),
                offset: None,
                limit: None,
            },
            working_dir,
            working_dir_fallback: fallback,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,

            workspace: None,
        }
    }

    fn workspace(temp: &tempfile::TempDir, bot: &str) -> std::path::PathBuf {
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(workspace.join(bot)).unwrap();
        workspace
    }

    fn read_frame(bot: &str, working_dir: Option<String>, fallback: bool) -> HostFrame {
        HostFrame::Read {
            id: 1,
            bot: bot.to_owned(),
            bot_folder: None,
            path: "marker.txt".to_owned(),
            working_dir,
            working_dir_fallback: fallback,
            access: AccessFrame::default(),

            workspace: None,
        }
    }

    fn write_frame(
        bot: &str,
        working_dir: Option<String>,
        fallback: bool,
        path: &str,
        content: &str,
    ) -> HostFrame {
        use base64::Engine as _;
        HostFrame::Write {
            id: 1,
            bot: bot.to_owned(),
            bot_folder: None,
            path: path.to_owned(),
            bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(content),
            working_dir,
            working_dir_fallback: fallback,
            access: AccessFrame::default(),

            workspace: None,
        }
    }

    #[tokio::test]
    async fn a_missing_configured_folder_falls_back_to_the_bot_folder_with_a_note() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
        let missing = temp.path().join("missing");
        let missing_text = missing.to_string_lossy().into_owned();
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_marker(&bot, Some(missing_text.clone()), true),
        )
        .await;
        let DeviceFrame::Result { status, output, .. } = answer else {
            panic!("the configured folder fell back: {answer:?}");
        };
        assert_eq!(status, ActionStatus::Succeeded);
        let expected = format!(
            "note: configured working folder \"{missing_text}\" was not found; using Bot workspace\n"
        );
        assert!(
            output.text.starts_with(&expected),
            "the note leads the output: {:?}",
            output.text
        );
        assert!(
            output.text.contains("bot-marker"),
            "the action ran in the Bot's folder: {:?}",
            output.text
        );
    }

    #[tokio::test]
    async fn an_explicit_missing_folder_still_fails() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        let missing = temp.path().join("missing");
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_marker(&bot, Some(missing.to_string_lossy().into_owned()), false),
        )
        .await;
        assert!(
            matches!(answer, DeviceFrame::Failed { .. }),
            "an explicit missing folder is not silently replaced: {answer:?}"
        );
    }

    #[tokio::test]
    async fn a_present_configured_folder_runs_there_without_a_note() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("marker.txt"), "configured-marker").unwrap();
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_marker(&bot, Some(project.to_string_lossy().into_owned()), true),
        )
        .await;
        let DeviceFrame::Result { status, output, .. } = answer else {
            panic!("the configured folder is served: {answer:?}");
        };
        assert_eq!(status, ActionStatus::Succeeded);
        assert!(
            !output.text.starts_with("note:"),
            "no fallback note when the folder exists: {:?}",
            output.text
        );
        assert!(
            output.text.contains("configured-marker"),
            "{:?}",
            output.text
        );
    }

    #[tokio::test]
    async fn a_file_configured_folder_falls_back_for_an_action() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
        let file = temp.path().join("blocked");
        std::fs::write(&file, "not a folder").unwrap();
        let file_text = file.to_string_lossy().into_owned();
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_marker(&bot, Some(file_text.clone()), true),
        )
        .await;
        let DeviceFrame::Result { status, output, .. } = answer else {
            panic!("a non-folder configured path falls back: {answer:?}");
        };
        assert_eq!(status, ActionStatus::Succeeded);
        let expected = format!(
            "note: configured working folder \"{file_text}\" was not found; using Bot workspace\n"
        );
        assert!(output.text.starts_with(&expected), "{:?}", output.text);
        assert!(output.text.contains("bot-marker"), "{:?}", output.text);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_permission_denied_configured_folder_fails_an_action() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
        let (configured, restore, inaccessible) = locked_folder(&temp);
        if !inaccessible {
            return;
        }
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_marker(&bot, Some(configured), true),
        )
        .await;
        drop(restore);
        assert!(
            matches!(answer, DeviceFrame::Failed { ref message, .. } if message.contains("Permission denied")),
            "the real permission error is reported instead of falling back: {answer:?}"
        );
    }

    #[tokio::test]
    async fn a_read_falls_back_only_for_a_configured_missing_folder() {
        use base64::Engine as _;

        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
        let missing = temp.path().join("missing").to_string_lossy().into_owned();
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_frame(&bot, Some(missing.clone()), true),
        )
        .await;
        let DeviceFrame::Bytes { bytes, .. } = answer else {
            panic!("a configured missing folder falls back to the Bot's folder: {answer:?}");
        };
        assert_eq!(
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(bytes)
                .unwrap(),
            b"bot-marker"
        );

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_frame(&bot, Some(missing), false),
        )
        .await;
        assert!(
            matches!(answer, DeviceFrame::Failed { .. }),
            "an explicit missing folder stays refused: {answer:?}"
        );
    }

    #[tokio::test]
    async fn a_read_falls_back_for_a_non_folder_but_keeps_permission_errors() {
        use base64::Engine as _;

        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
        let file = temp.path().join("blocked");
        std::fs::write(&file, "not a folder").unwrap();
        let file_text = file.to_string_lossy().into_owned();
        let config = config(workspace);
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_frame(&bot, Some(file_text.clone()), true),
        )
        .await;
        let DeviceFrame::Bytes { bytes, .. } = answer else {
            panic!("a non-folder configured path falls back: {answer:?}");
        };
        assert_eq!(
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(bytes)
                .unwrap(),
            b"bot-marker"
        );

        // An explicit file path is not replaced.
        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_frame(&bot, Some(file_text), false),
        )
        .await;
        assert!(
            matches!(answer, DeviceFrame::Failed { .. }),
            "an explicit non-folder stays refused: {answer:?}"
        );

        #[cfg(unix)]
        {
            let (configured, restore, inaccessible) = locked_folder(&temp);
            if inaccessible {
                let answer = execute_frame(
                    &config,
                    &[],
                    &[],
                    &runtimes,
                    &current,
                    read_frame(&bot, Some(configured), true),
                )
                .await;
                drop(restore);
                assert!(
                    matches!(answer, DeviceFrame::Failed { ref message, .. } if message.contains("Permission denied")),
                    "the permission error is preserved: {answer:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_write_falls_back_only_for_a_configured_missing_folder() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        let missing = temp.path().join("missing").to_string_lossy().into_owned();
        let config = config(workspace.clone());
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            write_frame(&bot, Some(missing.clone()), true, "written.txt", "hello"),
        )
        .await;
        let DeviceFrame::Result { status, output, .. } = &answer else {
            panic!("a configured missing folder falls back to the Bot's folder: {answer:?}");
        };
        assert_eq!(*status, ActionStatus::Succeeded);
        let expected_note = format!(
            "note: configured working folder \"{missing}\" was not found; using Bot workspace\n"
        );
        assert!(
            output.text.starts_with(&expected_note),
            "the receipt carries the fallback note: {:?}",
            output.text
        );
        assert!(
            output.text.contains("wrote 5 bytes to written.txt"),
            "the receipt keeps the written path: {:?}",
            output.text
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join(&bot).join("written.txt")).unwrap(),
            "hello"
        );

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            write_frame(&bot, Some(missing), false, "refused.txt", "no"),
        )
        .await;
        assert!(
            matches!(answer, DeviceFrame::Failed { .. }),
            "an explicit missing folder stays refused: {answer:?}"
        );
        assert!(!workspace.join(&bot).join("refused.txt").exists());
    }

    #[tokio::test]
    async fn a_write_falls_back_for_a_non_folder_but_keeps_permission_errors() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        let file = temp.path().join("blocked");
        std::fs::write(&file, "not a folder").unwrap();
        let file_text = file.to_string_lossy().into_owned();
        let config = config(workspace.clone());
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            write_frame(&bot, Some(file_text.clone()), true, "written.txt", "hello"),
        )
        .await;
        assert!(
            matches!(
                answer,
                DeviceFrame::Result {
                    status: ActionStatus::Succeeded,
                    ..
                }
            ),
            "a non-folder configured path falls back: {answer:?}"
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join(&bot).join("written.txt")).unwrap(),
            "hello"
        );

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            write_frame(&bot, Some(file_text), false, "refused.txt", "no"),
        )
        .await;
        assert!(
            matches!(answer, DeviceFrame::Failed { .. }),
            "an explicit non-folder stays refused: {answer:?}"
        );
        assert!(!workspace.join(&bot).join("refused.txt").exists());

        #[cfg(unix)]
        {
            let (configured, restore, inaccessible) = locked_folder(&temp);
            if inaccessible {
                let answer = execute_frame(
                    &config,
                    &[],
                    &[],
                    &runtimes,
                    &current,
                    write_frame(&bot, Some(configured), true, "permission-refused.txt", "no"),
                )
                .await;
                drop(restore);
                assert!(
                    matches!(answer, DeviceFrame::Failed { ref message, .. } if message.contains("Permission denied")),
                    "the permission error is preserved: {answer:?}"
                );
                assert!(
                    !workspace.join(&bot).join("permission-refused.txt").exists(),
                    "a denied folder must not write into the Bot's folder"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_configured_folder_that_disappears_before_open_falls_back_for_action_read_and_write()
    {
        use base64::Engine as _;

        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
        let config = config(workspace.clone());
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let vanished = |name: &str| {
            let project = temp.path().join(name);
            std::fs::create_dir_all(&project).unwrap();
            std::fs::remove_dir(&project).unwrap();
            project.to_string_lossy().into_owned()
        };

        let action = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_marker(&bot, Some(vanished("action-project")), true),
        )
        .await;
        let DeviceFrame::Result { status, output, .. } = action else {
            panic!("a disappeared configured folder falls back: {action:?}");
        };
        assert_eq!(status, ActionStatus::Succeeded);
        assert!(
            output.text.starts_with("note: configured working folder"),
            "{}",
            output.text
        );
        assert!(output.text.contains("bot-marker"), "{}", output.text);

        let read = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            read_frame(&bot, Some(vanished("read-project")), true),
        )
        .await;
        let DeviceFrame::Bytes { bytes, .. } = read else {
            panic!("a disappeared configured folder falls back for a read: {read:?}");
        };
        assert_eq!(
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(bytes)
                .unwrap(),
            b"bot-marker"
        );

        let write_project = vanished("write-project");
        let write = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            write_frame(
                &bot,
                Some(write_project.clone()),
                true,
                "written.txt",
                "hello",
            ),
        )
        .await;
        let DeviceFrame::Result { status, output, .. } = &write else {
            panic!("a disappeared configured folder falls back for a write: {write:?}");
        };
        assert_eq!(*status, ActionStatus::Succeeded);
        assert!(
            output.text.starts_with(&format!(
                "note: configured working folder \"{write_project}\" was not found; using Bot workspace\n"
            )),
            "the receipt carries the fallback note: {:?}",
            output.text
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join(&bot).join("written.txt")).unwrap(),
            "hello"
        );
    }

    #[tokio::test]
    async fn a_write_uses_a_present_configured_folder() {
        let temp = tempfile::tempdir().unwrap();
        let bot = Id::new().to_string();
        let workspace = workspace(&temp, &bot);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let config = config(workspace.clone());
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);

        let answer = execute_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            write_frame(
                &bot,
                Some(project.to_string_lossy().into_owned()),
                true,
                "written.txt",
                "hello",
            ),
        )
        .await;
        assert!(
            matches!(
                answer,
                DeviceFrame::Result {
                    status: ActionStatus::Succeeded,
                    ..
                }
            ),
            "a present configured folder is served: {answer:?}"
        );
        assert_eq!(
            std::fs::read_to_string(project.join("written.txt")).unwrap(),
            "hello"
        );
        assert!(!workspace.join(&bot).join("written.txt").exists());
    }

    #[test]
    fn a_browser_secret_command_clears_in_place_after_execution() {
        let mut command = crate::screen_driver::ScreenCommand::BrowserAct {
            action: neha::computer::BrowserAction::FillSecret {
                target: "@e1".to_owned(),
                text: "vault-secret".into(),
                allow_http: false,
                expected_origin: None,
            },
        };
        super::zeroize_screen_secret(&mut command);
        let crate::screen_driver::ScreenCommand::BrowserAct {
            action: neha::computer::BrowserAction::FillSecret { text, .. },
        } = &command
        else {
            panic!("the command stayed a browser secret fill");
        };
        assert!(text.is_empty());
    }
}

#[cfg(test)]
mod permission_tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::sync::{mpsc, watch};

    use crate::daemon::test_support::{
        config, empty_runtimes, execute_frame as execute_test_frame,
        execute_worker_frame as execute_test_worker_frame,
    };
    use crate::{ActionStatus, DeviceFrame, HostFrame, ToolOutput};
    use neha_computer::channel::PlatformPermission;

    use super::{permission_refresh_due, queue_answer, spawn_permission_refresh};

    fn permissions(state: &str) -> Vec<PlatformPermission> {
        vec![PlatformPermission {
            kind: "accessibility".to_owned(),
            state: state.to_owned(),
        }]
    }

    async fn next_frame(queued: &mut mpsc::Receiver<(String, usize)>) -> DeviceFrame {
        let (text, _) = tokio::time::timeout(Duration::from_secs(1), queued.recv())
            .await
            .expect("a frame is queued")
            .expect("the answer queue is open");
        serde_json::from_str(&text).expect("a queued frame is a DeviceFrame")
    }

    #[tokio::test]
    async fn a_permission_request_without_a_driver_answers_a_readable_failure() {
        let temp = tempfile::tempdir().unwrap();
        let config = config(temp.path().join("workspace"));
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);
        let answer = execute_test_frame(
            &config,
            &[],
            &[],
            &runtimes,
            &current,
            HostFrame::PermissionRequest {
                id: 7,
                permission: "accessibility".to_owned(),
                open_settings: false,
            },
        )
        .await;
        let DeviceFrame::Result {
            id,
            status,
            output,
            picture,
            ..
        } = answer
        else {
            panic!("permission request answers a Result");
        };
        assert_eq!(id, 7);
        assert_eq!(status, ActionStatus::Failed);
        assert!(picture.is_none());
        assert!(
            output.text.contains("no DSH CUA helper")
                && output.text.contains("grant the permission"),
            "{}",
            output.text
        );
    }

    #[test]
    fn only_a_successful_local_permission_request_refreshes_permissions() {
        let succeeded = DeviceFrame::Result {
            id: 1,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("ok"),
            picture: None,
            ui_preview: None,
        };
        let failed = DeviceFrame::Result {
            id: 1,
            status: ActionStatus::Failed,
            output: ToolOutput::full("no"),
            picture: None,
            ui_preview: None,
        };
        let snapshot = DeviceFrame::Permissions {
            permissions: permissions("denied"),
            desktop_power: None,
        };
        assert!(permission_refresh_due(true, false, &succeeded));
        assert!(!permission_refresh_due(true, false, &failed));
        assert!(!permission_refresh_due(true, true, &succeeded));
        assert!(!permission_refresh_due(false, false, &succeeded));
        assert!(!permission_refresh_due(true, false, &snapshot));
    }

    #[tokio::test(start_paused = true)]
    async fn a_local_permission_request_queues_its_result_then_fresh_permissions() {
        let (answers, mut queued) = mpsc::channel(8);
        let outbound = Arc::new(AtomicUsize::new(0));
        let result = DeviceFrame::Result {
            id: 7,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("opened the permission guide"),
            picture: None,
            ui_preview: None,
        };
        assert!(queue_answer(&answers, &outbound, result.clone()).await);

        let denied = permissions("denied");
        let granted = permissions("granted");
        let scripted = Arc::new(Mutex::new(VecDeque::from([
            denied.clone(),
            granted.clone(),
            granted.clone(),
            granted.clone(),
        ])));
        let probe = {
            let scripted = Arc::clone(&scripted);
            move || {
                let scripted = Arc::clone(&scripted);
                async move {
                    scripted
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("a scripted probe")
                }
            }
        };
        let (_stop, stop) = watch::channel(false);
        let mut refreshes = tokio::task::JoinSet::new();
        spawn_permission_refresh(&mut refreshes, answers, outbound, stop, probe);

        assert_eq!(next_frame(&mut queued).await, result);
        assert_eq!(
            next_frame(&mut queued).await,
            DeviceFrame::Permissions {
                permissions: denied,
                desktop_power: None,
            }
        );

        // The +2s probe sees the grant the User just made.
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(
            next_frame(&mut queued).await,
            DeviceFrame::Permissions {
                permissions: granted,
                desktop_power: None,
            }
        );

        // All reported permissions are now granted, so the refresh task stops
        // early instead of running the remaining follow-up probes.
        refreshes
            .join_next()
            .await
            .expect("the refresh task")
            .unwrap();
        assert_eq!(
            scripted.lock().unwrap().len(),
            2,
            "remaining probes are skipped once all permissions are granted"
        );
        assert!(
            queued.try_recv().is_err(),
            "unchanged permissions are not re-sent"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_permission_probe_is_ignored_without_changing_the_result() {
        let (answers, mut queued) = mpsc::channel(4);
        let outbound = Arc::new(AtomicUsize::new(0));
        let result = DeviceFrame::Result {
            id: 7,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("opened the permission guide"),
            picture: None,
            ui_preview: None,
        };
        assert!(queue_answer(&answers, &outbound, result.clone()).await);
        let (_stop, stop) = watch::channel(false);
        let mut refreshes = tokio::task::JoinSet::new();
        spawn_permission_refresh(&mut refreshes, answers, outbound, stop, || {
            std::future::pending::<Vec<PlatformPermission>>()
        });
        refreshes
            .join_next()
            .await
            .expect("the refresh task")
            .unwrap();
        assert_eq!(next_frame(&mut queued).await, result);
        assert!(
            queued.try_recv().is_err(),
            "a timed-out probe sends no permissions"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_the_channel_ends_the_permission_reprobes() {
        let (answers, mut queued) = mpsc::channel(4);
        let outbound = Arc::new(AtomicUsize::new(0));
        let probes = Arc::new(AtomicUsize::new(0));
        let probe = {
            let probes = Arc::clone(&probes);
            move || {
                let probes = Arc::clone(&probes);
                async move {
                    probes.fetch_add(1, Ordering::SeqCst);
                    permissions("denied")
                }
            }
        };
        let (stop_tx, stop) = watch::channel(false);
        let mut refreshes = tokio::task::JoinSet::new();
        spawn_permission_refresh(&mut refreshes, answers, outbound, stop, probe);
        assert_eq!(
            next_frame(&mut queued).await,
            DeviceFrame::Permissions {
                permissions: permissions("denied"),
                desktop_power: None,
            }
        );
        stop_tx.send_replace(true);
        refreshes
            .join_next()
            .await
            .expect("the refresh task")
            .unwrap();
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "no probe runs after the channel stops"
        );
        assert!(queued.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_worker_permission_request_answers_a_failure_without_refreshing() {
        let temp = tempfile::tempdir().unwrap();
        let config = config(temp.path().join("workspace"));
        let runtimes = empty_runtimes();
        let current = Mutex::new(None);
        let answer = execute_test_worker_frame(
            &config,
            &runtimes,
            &current,
            HostFrame::PermissionRequest {
                id: 9,
                permission: "accessibility".to_owned(),
                open_settings: false,
            },
        )
        .await;
        assert!(
            matches!(
                &answer,
                DeviceFrame::Result {
                    id: 9,
                    status: ActionStatus::Failed,
                    ..
                }
            ),
            "a worker permission request answers a failed Result: {answer:?}"
        );
        assert!(!permission_refresh_due(true, true, &answer));
    }

    #[tokio::test]
    async fn cancelled_control_worker_during_teardown_does_not_override_clean_stop() {
        let task = tokio::spawn(async { std::future::pending::<anyhow::Result<()>>().await });
        task.abort();
        let (result, panicked) = super::joined_control_result(task.await);
        assert!(result.is_ok(), "teardown abort must not surface an error");
        assert!(!panicked);

        let (result, panicked) =
            super::joined_control_result(Ok(Err(anyhow::anyhow!("geometry failed"))));
        assert!(result.is_err());
        assert!(!panicked);

        let panic_task: tokio::task::JoinHandle<anyhow::Result<()>> = tokio::spawn(async {
            panic!("boom");
        });
        let (result, panicked) = super::joined_control_result(panic_task.await);
        assert!(result.is_err());
        assert!(panicked);
    }
}

#[cfg(test)]
mod desktop_inbound_tests {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::StreamExt as _;
    use neha::computer::DesktopPowerState;
    use tokio::sync::broadcast;
    use tokio_tungstenite::tungstenite::Message;

    use crate::resident::Runtimes;
    use crate::{DesktopSettings, Desktops, DeviceFrame, ProcessManager};
    use neha_computer::local::mcp::McpHost;

    use super::super::desktop_events::{DesktopInboundEvent, DesktopPowerCell};
    use super::super::test_support::config as test_config;

    fn config_at(workspace: PathBuf) -> super::super::Config {
        test_config(workspace)
    }

    async fn next_device_frame(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> DeviceFrame {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("a device frame arrives")
                .expect("the socket stays open")
                .expect("a websocket message");
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).expect("a DeviceFrame");
            }
        }
    }

    #[test]
    fn desktop_power_fact_reports_only_desktop_managed_local_computers() {
        let powered = DesktopPowerCell::new(Some(DesktopPowerState {
            keep_awake: true,
            prevent_auto_lock: false,
        }));
        assert_eq!(
            super::desktop_power_fact(false, true, &powered),
            Some(DesktopPowerState {
                keep_awake: true,
                prevent_auto_lock: false,
            })
        );
        let absent = DesktopPowerCell::new(None);
        assert_eq!(
            super::desktop_power_fact(false, true, &absent),
            Some(DesktopPowerState::default())
        );
        assert_eq!(super::desktop_power_fact(true, true, &powered), None);
        assert_eq!(super::desktop_power_fact(false, false, &powered), None);
    }

    #[tokio::test]
    async fn an_unlock_event_probes_immediately_and_carries_the_latest_power_fact() {
        let workspace = tempfile::tempdir().expect("a temporary workspace");
        let config = config_at(workspace.path().to_path_buf());
        let (inbound, _) = broadcast::channel::<DesktopInboundEvent>(8);
        let sender = inbound.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listening socket");
        let address = listener.local_addr().expect("a bound address");
        let server_config = config.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("a test connection");
            let socket =
                tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(stream))
                    .await
                    .expect("the test channel upgrades");
            let (stop, _) = tokio::sync::watch::channel(false);
            let processes = Arc::new(ProcessManager::with_scope("desktop-inbound-test"));
            let mcp = Arc::new(McpHost::from_config(
                PathBuf::new(),
                neha_computer::local::mcp::McpConfig::default(),
            ));
            super::serve_channel(super::ChannelDeps {
                config: &server_config,
                hidden: &[],
                denied: &[],
                worker: false,
                socket,
                runtimes: Runtimes::default(),
                processes,
                local_apps: Arc::new(crate::screen_backend::LocalApps::default()),
                local_control: false,
                stop,
                machine: None,
                screen_input: None,
                desktops_override: Some(Arc::new(Desktops::new(
                    server_config.workspace.clone(),
                    DesktopSettings::default(),
                ))),
                mcp,
                active_workspace: Arc::new(std::sync::RwLock::new(server_config.workspace.clone())),
                workspace_history: Arc::new(std::sync::Mutex::new(HashSet::new())),
                workspace_store: None,
                work: Arc::new(super::super::work::WorkTracker::default()),
                space_channel_version: Some(super::CHANNEL_VERSION),
                timings: super::ChannelTimings::default(),
                computer_home: None,
                desktop_managed: true,
                desktop_inbound: Some(inbound),
                desktop_power: DesktopPowerCell::new(Some(DesktopPowerState::default())),
            })
            .await
        });
        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .expect("the test client connects");
        // The greeting is sent by the connection loop before serve_channel; the
        // channel's first frame is the background session sync.
        let first = next_device_frame(&mut client).await;
        assert!(
            matches!(first, DeviceFrame::ProcessSync { .. }),
            "{first:?}"
        );

        sender
            .send(DesktopInboundEvent::DesktopPower {
                keep_awake: true,
                prevent_auto_lock: true,
            })
            .expect("the desktop power event is delivered");
        let powered = next_device_frame(&mut client).await;
        assert!(
            matches!(
                powered,
                DeviceFrame::Permissions {
                    desktop_power: Some(DesktopPowerState {
                        keep_awake: true,
                        prevent_auto_lock: true,
                    }),
                    ..
                }
            ),
            "{powered:?}"
        );

        // Unlocking and locking each trigger an immediate probe without
        // waiting for the Space's next permission query or heartbeat.
        for event in [
            DesktopInboundEvent::DesktopUnlocked,
            DesktopInboundEvent::DesktopLocked,
        ] {
            sender.send(event).expect("the session event is delivered");
            let probed = next_device_frame(&mut client).await;
            assert!(
                matches!(
                    probed,
                    DeviceFrame::Permissions {
                        desktop_power: Some(DesktopPowerState {
                            keep_awake: true,
                            prevent_auto_lock: true,
                        }),
                        ..
                    }
                ),
                "{probed:?}"
            );
        }

        let _ = client.close(None).await;
        server.abort();
        let _ = server.await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unlock_during_a_probe_still_probes_again() {
        use std::os::unix::fs::PermissionsExt as _;

        use sha2::{Digest as _, Sha256};

        let workspace = tempfile::tempdir().expect("a temporary workspace");
        let config = config_at(workspace.path().to_path_buf());
        let driver_root = tempfile::tempdir().expect("a temporary driver root");
        let marker = driver_root.path().join("probe-started");
        let release = driver_root.path().join("probe-release");
        let install = driver_root.path().join("agent-desktop/1.4.1");
        std::fs::create_dir_all(&install).expect("the fake driver directory");
        let script = format!(
            "#!/bin/sh\nset -eu\nif [ \"$1\" != \"status\" ]; then exit 2; fi\ntouch \"{}\"\ni=0\nwhile [ ! -e \"{}\" ] && [ \"$i\" -lt 500 ]; do sleep 0.01; i=$((i+1)); done\nprintf '{{\"version\":\"2.7\",\"ok\":true,\"command\":\"status\",\"data\":{{\"version\":\"1.4.1\",\"platform\":\"{}\",\"permissions\":{{\"accessibility\":{{\"state\":\"granted\"}}}},\"supported_surfaces\":[\"window\"]}}}}\\n'\n",
            marker.display(),
            release.display(),
            std::env::consts::OS,
        );
        let helper = if cfg!(target_os = "macos") {
            "agent-desktop-macos-helper"
        } else {
            "agent-desktop-linux-clipboard-owner"
        };
        let mut receipt = String::new();
        for (name, bytes) in [
            ("agent-desktop", script.as_str()),
            (helper, "unused helper"),
        ] {
            let path = install.join(name);
            std::fs::write(&path, bytes).expect("the fake driver file");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("an executable fake driver");
            let hash: String = Sha256::digest(bytes.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            receipt.push_str(&format!("{hash}  {name}\n"));
        }
        std::fs::write(install.join("SHA256SUMS"), receipt).expect("the fake driver receipt");

        let (inbound, _) = broadcast::channel::<DesktopInboundEvent>(8);
        let sender = inbound.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listening socket");
        let address = listener.local_addr().expect("a bound address");
        let server_config = config.clone();
        let server_root = driver_root.path().to_path_buf();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("a test connection");
            let socket =
                tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(stream))
                    .await
                    .expect("the test channel upgrades");
            let (stop, _) = tokio::sync::watch::channel(false);
            let processes = Arc::new(ProcessManager::with_scope("desktop-reprobe-test"));
            let mcp = Arc::new(McpHost::from_config(
                PathBuf::new(),
                neha_computer::local::mcp::McpConfig::default(),
            ));
            super::serve_channel(super::ChannelDeps {
                config: &server_config,
                hidden: &[],
                denied: &[],
                worker: false,
                socket,
                runtimes: Runtimes::default(),
                processes,
                local_apps: Arc::new(crate::screen_backend::LocalApps::new(&server_root)),
                local_control: false,
                stop,
                machine: None,
                screen_input: None,
                desktops_override: Some(Arc::new(Desktops::new(
                    server_config.workspace.clone(),
                    DesktopSettings::default(),
                ))),
                mcp,
                active_workspace: Arc::new(std::sync::RwLock::new(server_config.workspace.clone())),
                workspace_history: Arc::new(std::sync::Mutex::new(HashSet::new())),
                workspace_store: None,
                work: Arc::new(super::super::work::WorkTracker::default()),
                space_channel_version: Some(super::CHANNEL_VERSION),
                timings: super::ChannelTimings::default(),
                computer_home: None,
                desktop_managed: true,
                desktop_inbound: Some(inbound),
                desktop_power: DesktopPowerCell::new(Some(DesktopPowerState::default())),
            })
            .await
        });
        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .expect("the test client connects");
        let first = next_device_frame(&mut client).await;
        assert!(
            matches!(first, DeviceFrame::ProcessSync { .. }),
            "{first:?}"
        );

        sender
            .send(DesktopInboundEvent::DesktopUnlocked)
            .expect("the unlock event is delivered");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the first probe starts");
        sender
            .send(DesktopInboundEvent::DesktopUnlocked)
            .expect("the unlock during the probe is delivered");
        // Give the reader a turn to consume the queued event while the probe
        // waits for the release file.
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::fs::write(&release, b"release").expect("the probe release");
        for expected in 1..=2 {
            let probed = next_device_frame(&mut client).await;
            assert!(
                matches!(probed, DeviceFrame::Permissions { .. }),
                "probe {expected} answered with {probed:?}"
            );
        }

        let _ = client.close(None).await;
        server.abort();
        let _ = server.await;
    }
}
