//! Applies one `ApplyUpdate` frame beside a channel's frame loops.
//!
//! The reader of a full channel and the `update_only` maintenance loop both
//! hand an update request to [`serve_update`] and keep answering heartbeats
//! while it runs, because a download can take minutes and the Space closes a
//! channel that stops answering. The task reports every stage to the Space,
//! waits for active Runs to finish without ever ending one, and only then
//! lets the engine replace the executable. A channel that ends mid-update
//! stops the task; every staged file goes with it.
//!
//! A Desktop-managed Computer never replaces itself here: the task forwards
//! the request to the Desktop shell, which owns the app and its bundled
//! Computer, and reports that the shell took over.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use neha::computer::{ComputerUpdateCapability, UpdateStage, UpdateUnavailableReason};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use super::channel::{OUTBOUND_QUEUE_BYTES, flush_answers, release_bytes, within_byte_budget};
use super::config::Config;
use super::desktop_events::{DesktopControlEvent, DesktopInboundEvent, emit as emit_desktop_event};
use super::update_engine::{
    IDLE_TIMEOUT, Progress, ProgressSink, SpaceSource, UpdateEngine, UpdateError, UpdateRequest,
    exec_into_current, restart_failed,
};
use crate::{DeviceFrame, HostFrame};

/// How often an update waiting for Runs looks again.
const IDLE_POLL: Duration = Duration::from_millis(500);

/// The longest a Space-triggered Desktop update may take before the daemon
/// stops waiting for progress from the shell.
const DESKTOP_REMOTE_INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Captures control events in tests instead of writing them to stdout.
type DesktopEventSink = Arc<dyn Fn(DesktopControlEvent) + Send + Sync>;

/// Where an update task queues its frames toward the Space.
#[derive(Clone)]
pub(super) struct Outbound {
    queue: mpsc::Sender<(String, usize)>,
    bytes: Arc<AtomicUsize>,
    flush: mpsc::UnboundedSender<oneshot::Sender<()>>,
    write_timeout: Duration,
}

impl Outbound {
    pub(super) fn new(
        queue: mpsc::Sender<(String, usize)>,
        bytes: Arc<AtomicUsize>,
        flush: mpsc::UnboundedSender<oneshot::Sender<()>>,
        write_timeout: Duration,
    ) -> Self {
        Self {
            queue,
            bytes,
            flush,
            write_timeout,
        }
    }

    /// Queues one frame without waiting for room; `false` when the queue is
    /// full or gone. A progress frame that does not fit is dropped: the next
    /// stage report says the same thing.
    pub(super) fn try_send(&self, frame: &DeviceFrame) -> bool {
        let Ok(text) = serde_json::to_string(frame) else {
            return false;
        };
        let size = text.len();
        if !within_byte_budget(&self.bytes, OUTBOUND_QUEUE_BYTES, size) {
            return false;
        }
        match self.queue.try_send((text, size)) {
            Ok(()) => true,
            Err(_) => {
                release_bytes(&self.bytes, size);
                false
            }
        }
    }

    /// Asks the writer to send everything queued before the process is
    /// replaced, bounded by the channel's write timeout.
    async fn flush(&self) -> bool {
        flush_answers(&self.flush, self.write_timeout).await
    }
}

/// Everything one update task needs from its channel.
pub(super) struct UpdateChannel {
    /// The pairing the update is fetched for.
    pub(super) config: Config,
    /// Where progress frames go.
    pub(super) outbound: Outbound,
    /// Set when the channel ends; the task stops and reports nothing more.
    pub(super) stop: watch::Receiver<bool>,
    /// Whether a Run is active on this Computer now.
    pub(super) busy: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Every in-flight request in this daemon process.
    pub(super) work: Arc<super::work::WorkTracker>,
    /// The Computer home that holds the pending update record.
    pub(super) computer_home: PathBuf,
    /// Whether this channel serves a Hosted Worker, which never updates itself.
    pub(super) worker: bool,
    /// The newest channel version the connected Space reported in its greeting.
    pub(super) space_channel_version: Option<u32>,
    /// One-shot permit for this channel's single in-flight update slot.
    pub(super) permit: UpdatePermit,
    /// Linearizes channel-teardown abort against disk installation so
    /// `spawn_reader` / `serve_maintenance` can never abort `serve_update`
    /// after `engine.install()` starts touching disk.
    pub(super) commit: UpdateCommitGate,
    /// Optional MCP host to shut down cleanly right before `exec`.
    pub(super) mcp: Option<Arc<neha_computer::local::mcp::McpHost>>,
    /// Whether this daemon is managed by the Desktop shell.
    pub(super) desktop_managed: bool,
    /// Progress reports from the Desktop shell's stdin control pipe.
    pub(super) desktop_inbound: Option<broadcast::Receiver<DesktopInboundEvent>>,
    /// How this Computer can receive updates; `None` detects from the process.
    pub(super) update_capability: Option<ComputerUpdateCapability>,
    /// Captures control events in tests instead of writing the stdout pipe.
    pub(super) desktop_event: Option<DesktopEventSink>,
}

impl UpdateChannel {
    /// Emits one control event through the injected sink or the stdout pipe.
    fn emit_desktop(&self, event: DesktopControlEvent) {
        if let Some(sink) = &self.desktop_event {
            sink(event);
        } else {
            emit_desktop_event(event);
        }
    }

    /// How this Computer can receive updates, honoring the injected fact.
    fn capability(&self, trust_space_builds: bool) -> ComputerUpdateCapability {
        if let Some(capability) = &self.update_capability {
            capability.clone()
        } else if self.desktop_managed {
            ComputerUpdateCapability::DesktopApp
        } else {
            super::update::detect_update_capability_with_trust(trust_space_builds)
        }
    }
}

/// Three-state CAS gate synchronizing update commit with channel teardown.
///
/// Whichever side transitions `PENDING` first wins:
/// - `try_abort()` winning (`PENDING -> ABORTED`) lets teardown call
///   `task.abort()` while guaranteeing `serve_update` will never call
///   `engine.install()`.
/// - `try_commit()` winning (`PENDING -> COMMITTED`) guarantees teardown will
///   not call `task.abort()` and will instead await `install()` ->
///   `mcp.shutdown()` -> `exec_into_current()`.
#[derive(Clone, Default)]
pub(super) struct UpdateCommitGate(Arc<AtomicU8>);

impl UpdateCommitGate {
    const PENDING: u8 = 0;
    const COMMITTED: u8 = 1;
    const ABORTED: u8 = 2;

    /// Transitions `PENDING -> COMMITTED`; returns `false` if teardown already
    /// won the race to abort.
    pub(super) fn try_commit(&self) -> bool {
        self.0
            .compare_exchange(
                Self::PENDING,
                Self::COMMITTED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    /// Transitions `PENDING -> ABORTED`; returns `false` if `serve_update`
    /// already committed to installing.
    pub(super) fn try_abort(&self) -> bool {
        self.0
            .compare_exchange(
                Self::PENDING,
                Self::ABORTED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }
}

/// Tracks the single in-flight update slot owned by one channel.
#[derive(Default)]
pub(super) struct UpdateSlot(Arc<AtomicBool>);

impl UpdateSlot {
    /// Claims the slot when no update is in flight; returns `None` when busy.
    pub(super) fn try_acquire(&self) -> Option<UpdatePermit> {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| UpdatePermit {
                slot: Arc::clone(&self.0),
                released: AtomicBool::new(false),
            })
    }
}

/// One-shot permit for a single in-flight update task.
///
/// Releasing before a terminal frame hits the wire lets an immediate follow-up
/// `ApplyUpdate` proceed without racing task unwinding, while the per-permit
/// `released` flag ensures `Drop` never clears a later update's permit.
pub(super) struct UpdatePermit {
    slot: Arc<AtomicBool>,
    released: AtomicBool,
}

impl UpdatePermit {
    fn release(&self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            self.slot.store(false, Ordering::SeqCst);
        }
    }
}

impl Drop for UpdatePermit {
    fn drop(&mut self) {
        self.release();
    }
}

/// The progress sink of one request.
struct Sink<'a> {
    outbound: &'a Outbound,
    request_id: &'a str,
    permit: &'a UpdatePermit,
}

impl ProgressSink for Sink<'_> {
    fn progress(&self, progress: Progress) {
        let _ = self.send(progress.stage, progress.progress_pct, progress.message);
    }
}

impl Sink<'_> {
    fn send(&self, stage: UpdateStage, progress_pct: Option<u8>, message: Option<String>) -> bool {
        if stage.is_terminal() {
            // Release this task's permit before queuing the terminal frame so a
            // Space sending a follow-up `ApplyUpdate` as soon as it reads
            // `Failed` never races this task's drop/return epilogue.
            self.permit.release();
        }
        self.outbound.try_send(&DeviceFrame::UpdateProgress {
            request_id: self.request_id.to_owned(),
            stage,
            progress_pct,
            message,
        })
    }
}

/// Serves one `ApplyUpdate` frame until it reports a terminal stage or the
/// executable is replaced out from under the task.
pub(super) async fn serve_update(mut channel: UpdateChannel, frame: HostFrame) {
    let HostFrame::ApplyUpdate {
        request_id,
        target_version,
        target_build_id,
        manifest_path,
        expected_sha256,
        desktop_feed_ticket,
        install_when_ready,
    } = frame
    else {
        return;
    };
    let desktop_inbound = channel.desktop_inbound.take();
    let outbound = channel.outbound.clone();
    let sink = Sink {
        outbound: &outbound,
        request_id: &request_id,
        permit: &channel.permit,
    };
    let failed = |sink: &Sink<'_>, message: &str| {
        let _ = sink.send(UpdateStage::Failed, None, Some(scrub(message)));
    };
    let request = match UpdateRequest::new(
        request_id.clone(),
        target_version.clone(),
        target_build_id.clone(),
        manifest_path.clone(),
        expected_sha256.clone(),
    ) {
        Ok(request) => request,
        Err(error) => return failed(&sink, &error.to_string()),
    };
    if neha::computer::target_is_downgrade(
        channel.space_channel_version,
        &request.target_version,
        neha::computer::CHANNEL_VERSION,
        neha::build_info::APP_VERSION,
    ) {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.update.refused",
            space_key = %channel.config.space_key,
            computer_id = %channel.config.computer,
            request_id = %request_id,
            reason = "older_target",
            target_version = %request.target_version,
            space_channel_version = channel.space_channel_version.unwrap_or(0),
            "refusing to downgrade this Computer to an older Space release"
        );
        return failed(&sink, neha::computer::UPDATE_DOWNGRADE_REFUSAL);
    }
    tracing::info!(
        target: "neha::computer",
        event = "computer.update.queued",
        space_key = %channel.config.space_key,
        computer_id = %channel.config.computer,
        request_id = %request_id,
        target_version = %target_version,
        "the Space asked this Computer to update"
    );
    sink.send(UpdateStage::Queued, None, None);
    let trust = super::update_engine::TrustPolicy::from_env()
        .with_trust_space_builds(channel.config.trust_space_builds);
    // A Desktop-managed Computer is updated through its shell; a Computer
    // that cannot replace itself says why and stays as it is.
    match channel.capability(trust.trust_space_builds) {
        ComputerUpdateCapability::DesktopApp => {
            let direct_unroutable = channel.config.direct.is_some()
                || is_direct_peer_url(channel.config.display_space_url());
            let bound = !direct_unroutable
                && desktop_feed_ticket.is_some()
                && request.expected_sha256.is_some();
            if install_when_ready {
                // Without an inbound pipe the shell could start an automatic
                // restart while the Space immediately hears Failed, so refuse
                // before asking the shell to install anything.
                let Some(mut inbound) = desktop_inbound else {
                    failed(
                        &sink,
                        "the Desktop shell did not provide an update progress channel",
                    );
                    return;
                };
                forward_to_desktop(
                    &channel,
                    &request,
                    if direct_unroutable {
                        None
                    } else {
                        desktop_feed_ticket.as_deref()
                    },
                    direct_unroutable,
                    true,
                );
                serve_desktop_remote_install(&channel, &sink, &request_id, &outbound, &mut inbound)
                    .await;
                return;
            }
            forward_to_desktop(
                &channel,
                &request,
                if direct_unroutable {
                    None
                } else {
                    desktop_feed_ticket.as_deref()
                },
                direct_unroutable,
                false,
            );
            if bound {
                sink.send(
                    UpdateStage::Installing,
                    None,
                    Some(
                        "handed off to the Desktop shell; it verifies the package before offering installation"
                            .to_owned(),
                    ),
                );
            } else if direct_unroutable {
                failed(
                    &sink,
                    "this direct-paired Space cannot serve a Desktop feed directly; \
                     the Desktop shell will check its official update source instead",
                );
            } else {
                // The Space feed is usable only when its ticket and the
                // signed manifest's artifact digest both travel in the
                // request. The shell still checks the official feed, but the
                // Space hears that this unbound request did not install.
                failed(
                    &sink,
                    "the Space did not bind this Desktop update to a verified artifact digest; \
                     the Desktop shell will check its official update source instead",
                );
            }
            return;
        }
        ComputerUpdateCapability::ManualOnly { reason } => {
            return failed(&sink, &manual_reason(reason));
        }
        ComputerUpdateCapability::OneClick => {}
    }
    if channel.worker {
        return failed(
            &sink,
            "a Hosted Worker is replaced by its Supervisor, never by the Space",
        );
    }
    let engine = match UpdateEngine::new(
        SpaceSource::from_config(&channel.config),
        channel.computer_home.clone(),
        trust,
    ) {
        Ok(engine) => engine,
        Err(error) => return failed(&sink, &error.to_string()),
    };
    let mut channel_stop = channel.stop.clone();
    if *channel_stop.borrow_and_update() {
        return;
    }
    let mut cancelled_stop = channel.stop.clone();
    let cancelled = async move {
        if !*cancelled_stop.borrow_and_update() {
            let _ = cancelled_stop.changed().await;
        }
    };
    // Download, warm up, verify, extract, and pre-run with the work gate OPEN
    // so active Runs on every Space keep executing during slow transfers.
    let prepared = tokio::select! {
        biased;
        _ = channel_stop.changed() => return,
        prepared = engine.prepare(&request, &sink, cancelled) => match prepared {
            Ok(prepared) => prepared,
            Err(UpdateError::Cancelled(_)) => return,
            Err(error) => {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.update.failed",
                    space_key = %channel.config.space_key,
                    computer_id = %channel.config.computer,
                    request_id = %request_id,
                    error_message = scrub(&error.to_string()).as_str(),
                    "the update did not replace this Computer's executable"
                );
                return failed(&sink, &error.to_string());
            }
        },
    };
    // Wait until every Space in this daemon is idle, then hold `_update_gate`
    // closed across install, progress flush, and exec so no new work starts in
    // the swap gap. The idle window begins only after `prepare()` succeeds.
    let deadline = Instant::now() + IDLE_TIMEOUT;
    let Some(_update_gate) = wait_for_idle_and_lock(&channel, &sink, deadline).await else {
        return;
    };
    sink.send(UpdateStage::Restarting, None, None);
    let flushed = outbound.flush().await;
    tracing::info!(
        target: "neha::computer",
        event = "computer.update.restart",
        space_key = %channel.config.space_key,
        computer_id = %channel.config.computer,
        request_id = %request_id,
        from_version = neha::build_info::APP_VERSION,
        to_version = %prepared.resolved.manifest.version,
        progress_flushed = flushed,
        "replacing this process with the new executable"
    );
    // Linearize disk install against channel teardown: if the channel already
    // ended or teardown won `try_abort()`, return before touching disk. Once
    // `try_commit()` succeeds, teardown will never call `task.abort()`, so
    // `install()` -> `mcp.shutdown()` -> `exec_into_current()` runs to
    // completion without mid-commit cancellation.
    if *channel.stop.borrow() || !channel.commit.try_commit() {
        return;
    }
    let installed = match engine.install(prepared, &request) {
        Ok(installed) => installed,
        Err(error) => return failed(&sink, &error.to_string()),
    };
    if let Some(mcp) = &channel.mcp {
        let _ = tokio::time::timeout(Duration::from_secs(5), mcp.shutdown()).await;
    }
    let restart = exec_into_current(engine.current_exe());
    // The kernel refused the new image, so this process is still the previous
    // executable: put it back on disk, report the failure, and end, because a
    // failed `exec` leaves the process unfit to keep serving in.
    let undone = engine.undo(&installed).err();
    let mut message = restart.to_string();
    if let Some(undo) = undone {
        message.push_str(&format!("; {undo}"));
    }
    failed(&sink, &message);
    let _ = outbound.flush().await;
    restart_failed(&message);
}

/// Waits until no Run is active across any Space, up to `deadline`, without
/// ending one or blocking in-flight Runs from finishing their next action,
/// then locks the work gate and re-verifies idle before returning the gate.
///
/// Reports `WaitingForIdle` once while it waits and `Failed` when the deadline
/// passes. Returns `None` when the update must stop (deadline or channel end).
async fn wait_for_idle_and_lock(
    channel: &UpdateChannel,
    sink: &Sink<'_>,
    deadline: Instant,
) -> Option<super::work::UpdateGate> {
    wait_for_idle_and_lock_with_poll(channel, sink, deadline, IDLE_POLL).await
}

async fn wait_for_idle_and_lock_with_poll(
    channel: &UpdateChannel,
    sink: &Sink<'_>,
    deadline: Instant,
    poll: Duration,
) -> Option<super::work::UpdateGate> {
    let mut stop = channel.stop.clone();
    let mut reported = false;
    loop {
        // A channel that already ended hears nothing more.
        if *stop.borrow_and_update() {
            return None;
        }
        if !(channel.busy)() && channel.work.is_idle() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let gate = tokio::select! {
                biased;
                _ = stop.changed() => return None,
                () = tokio::time::sleep(remaining) => {
                    if !reported {
                        sink.send(UpdateStage::WaitingForIdle, None, None);
                    }
                    sink.send(
                        UpdateStage::Failed,
                        None,
                        Some(format!(
                            "an active Run did not finish within {} minutes; nothing was replaced",
                            IDLE_TIMEOUT.as_secs() / 60
                        )),
                    );
                    return None;
                }
                gate = channel.work.update() => gate,
            };
            // Re-check process-wide busy with the gate closed. If a Run started
            // a run-bound process or queued an action in the race gap, drop the
            // gate so that Run can finish without hitting a closed work gate.
            if !(channel.busy)() && channel.work.is_idle() {
                return Some(gate);
            }
            drop(gate);
        }
        if !reported {
            reported = true;
            sink.send(UpdateStage::WaitingForIdle, None, None);
        }
        if Instant::now() >= deadline {
            sink.send(
                UpdateStage::Failed,
                None,
                Some(format!(
                    "an active Run did not finish within {} minutes; nothing was replaced",
                    IDLE_TIMEOUT.as_secs() / 60
                )),
            );
            return None;
        }
        tokio::select! {
            biased;
            _ = stop.changed() => return None,
            () = tokio::time::sleep(poll) => {}
        }
    }
}

/// Whether `url` uses the unroutable `.p2p.neha.invalid` direct-peer origin.
fn is_direct_peer_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| host.ends_with(".p2p.neha.invalid"))
}

/// Sends one stage frame, flushing once and retrying when the bounded queue
/// was full, so a `Restarting` or terminal report is never silently dropped.
async fn send_reliably(
    sink: &Sink<'_>,
    outbound: &Outbound,
    stage: UpdateStage,
    progress_pct: Option<u8>,
    message: Option<String>,
) {
    if sink.send(stage, progress_pct, message.clone()) {
        return;
    }
    let _ = outbound.flush().await;
    let _ = sink.send(stage, progress_pct, message);
}

/// Forwards the Desktop shell's update progress until it restarts or fails.
///
/// On `Restarting`, the daemon sends and flushes the progress frame before
/// emitting [`DesktopControlEvent::DesktopUpdateAck`], so the shell may stop
/// the daemon only after the Space has received the restart report. The task
/// keeps listening afterwards: a normal restart ends it through `stop`, while
/// an install failure before shutdown still reaches the Space as `Failed`.
async fn serve_desktop_remote_install(
    channel: &UpdateChannel,
    sink: &Sink<'_>,
    request_id: &str,
    outbound: &Outbound,
    inbound: &mut broadcast::Receiver<DesktopInboundEvent>,
) {
    let mut stop = channel.stop.clone();
    if *stop.borrow_and_update() {
        return;
    }
    let deadline = tokio::time::Instant::now() + DESKTOP_REMOTE_INSTALL_TIMEOUT;
    let mut acknowledged = false;
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            () = tokio::time::sleep_until(deadline) => {
                if acknowledged {
                    return;
                }
                send_reliably(
                    sink,
                    outbound,
                    UpdateStage::Failed,
                    None,
                    Some(
                        "the Desktop shell did not finish the update within 20 minutes; nothing was replaced"
                            .to_owned(),
                    ),
                )
                .await;
                let _ = outbound.flush().await;
                return;
            }
            event = inbound.recv() => match event {
                Ok(DesktopInboundEvent::DesktopUpdateProgress {
                    request_id: id,
                    stage,
                    progress_pct,
                    message,
                }) if id == request_id => {
                    let message = message.as_deref().map(scrub);
                    if stage == UpdateStage::Restarting {
                        if !acknowledged {
                            send_reliably(
                                sink,
                                outbound,
                                UpdateStage::Restarting,
                                progress_pct,
                                message,
                            )
                            .await;
                            let _ = outbound.flush().await;
                            channel.emit_desktop(DesktopControlEvent::DesktopUpdateAck {
                                request_id: request_id.to_owned(),
                            });
                            acknowledged = true;
                        }
                        continue;
                    }
                    if stage.is_terminal() {
                        send_reliably(sink, outbound, stage, progress_pct, message).await;
                        let _ = outbound.flush().await;
                        return;
                    }
                    if !acknowledged {
                        let _ = sink.send(stage, progress_pct, message);
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        target: "neha::computer",
                        event = "computer.update.desktop_progress_lagged",
                        space_key = %channel.config.space_key,
                        computer_id = %channel.config.computer,
                        request_id = %request_id,
                        skipped,
                        "the Desktop update progress pipe fell behind and dropped reports"
                    );
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
        }
    }
}

/// Builds the control event that hands a Space update to the Desktop shell.
fn desktop_handoff_event(
    channel: &UpdateChannel,
    request: &UpdateRequest,
    desktop_feed_ticket: Option<&str>,
    direct_unroutable: bool,
    auto_install: bool,
) -> DesktopControlEvent {
    DesktopControlEvent::DesktopUpdate {
        space_key: channel.config.space_key.clone(),
        computer_id: channel.config.computer.clone(),
        space_url: (!direct_unroutable).then(|| channel.config.display_space_url().to_owned()),
        request_id: request.request_id.clone(),
        target_version: request.target_version.clone(),
        target_build_id: request.target_build_id.clone(),
        manifest_path: request.manifest_path.clone(),
        expected_sha256: request.expected_sha256.clone(),
        desktop_feed_ticket: if direct_unroutable {
            None
        } else {
            desktop_feed_ticket.map(str::to_owned)
        },
        auto_install,
    }
}

/// Tells the Desktop shell, which reads this daemon's stdout control pipe, to
/// update.
fn forward_to_desktop(
    channel: &UpdateChannel,
    request: &UpdateRequest,
    desktop_feed_ticket: Option<&str>,
    direct_unroutable: bool,
    auto_install: bool,
) {
    // stdout is the Desktop-managed child's private control pipe. The shell
    // consumes this event before forwarding stdout, so the short-lived ticket
    // never enters stderr or the Desktop log. stderr carries only redacted
    // diagnostics for a person reading logs.
    channel.emit_desktop(desktop_handoff_event(
        channel,
        request,
        desktop_feed_ticket,
        direct_unroutable,
        auto_install,
    ));
    tracing::info!(
        target: "neha::computer",
        event = "computer.update.desktop_requested",
        space_key = %channel.config.space_key,
        computer_id = %channel.config.computer,
        space_url = %channel.config.display_space_url(),
        request_id = %request.request_id,
        target_version = %request.target_version,
        target_build_id = request.target_build_id.as_deref().unwrap_or(""),
        manifest_path = %request.manifest_path,
        expected_sha256 = request.expected_sha256.as_deref().unwrap_or(""),
        "the Desktop shell is asked to update this Computer"
    );
}

/// The sentence a `ManualOnly` capability reports for `reason`.
fn manual_reason(reason: UpdateUnavailableReason) -> String {
    let why = match reason {
        UpdateUnavailableReason::PackageManager => {
            "Neha was installed by a package manager, which must update it"
        }
        UpdateUnavailableReason::ReadOnlyBinary => {
            "the directory holding the Neha executable is not writable"
        }
        UpdateUnavailableReason::DevBuild => {
            "this is a development build, which its owner replaces"
        }
        UpdateUnavailableReason::UnsupportedPlatform => "this platform has no self-update path",
        UpdateUnavailableReason::LegacyDaemon => {
            "this daemon is too old to receive a remote update"
        }
    };
    format!("this Computer cannot update itself: {why}")
}

fn scrub(message: &str) -> String {
    neha::diagnostics::scrub_error(message)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::time::{Duration, Instant};

    use tokio::sync::{broadcast, mpsc};

    use super::{
        IDLE_TIMEOUT, Outbound, Sink, UpdateChannel, UpdateCommitGate, UpdateRequest, UpdateSlot,
        desktop_handoff_event, is_direct_peer_url, manual_reason, send_reliably, serve_update,
        wait_for_idle_and_lock, wait_for_idle_and_lock_with_poll,
    };
    use crate::daemon::desktop_events::{DesktopControlEvent, DesktopInboundEvent};
    use crate::daemon::test_support::config;
    use crate::{DeviceFrame, HostFrame, UpdateStage};

    fn outbound() -> (Outbound, mpsc::Receiver<(String, usize)>) {
        let (queue, receiver) = mpsc::channel(16);
        let (flush, _) = mpsc::unbounded_channel();
        (
            Outbound::new(
                queue,
                Arc::new(AtomicUsize::new(0)),
                flush,
                crate::daemon::ChannelTimings::default().write_timeout,
            ),
            receiver,
        )
    }

    /// A channel whose stop sender the caller keeps alive for the test.
    fn channel(
        outbound: Outbound,
        busy: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> (UpdateChannel, tokio::sync::watch::Sender<bool>) {
        let (stop_tx, stop) = tokio::sync::watch::channel(false);
        let channel = UpdateChannel {
            config: config(tempfile::tempdir().unwrap().path().to_path_buf()),
            outbound,
            stop,
            busy,
            work: Arc::new(crate::daemon::WorkTracker::default()),
            computer_home: tempfile::tempdir().unwrap().path().to_path_buf(),
            worker: false,
            space_channel_version: Some(neha::computer::CHANNEL_VERSION),
            permit: UpdateSlot::default()
                .try_acquire()
                .expect("a fresh update slot is free"),
            commit: UpdateCommitGate::default(),
            mcp: None,
            desktop_managed: false,
            desktop_inbound: None,
            update_capability: None,
            desktop_event: None,
        };
        (channel, stop_tx)
    }

    fn apply(request_id: &str, manifest_path: &str) -> HostFrame {
        HostFrame::ApplyUpdate {
            request_id: request_id.to_owned(),
            target_version: "2027.1.1".to_owned(),
            target_build_id: None,
            manifest_path: manifest_path.to_owned(),
            expected_sha256: None,
            desktop_feed_ticket: None,
            install_when_ready: false,
        }
    }

    /// Reads queued frames until a terminal update stage for `request_id`.
    fn terminal(frames: &[(String, usize)], request_id: &str) -> (UpdateStage, Option<String>) {
        let stages = frames
            .iter()
            .filter_map(|(text, _)| serde_json::from_str::<DeviceFrame>(text).ok())
            .filter_map(|frame| match frame {
                DeviceFrame::UpdateProgress {
                    request_id: id,
                    stage,
                    message,
                    ..
                } if id == request_id => Some((stage, message)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let last = stages.last().cloned().expect("a progress frame");
        assert!(last.0.is_terminal(), "{stages:?}");
        last
    }

    #[tokio::test]
    async fn an_escaping_manifest_path_fails_before_anything_is_requested() {
        let (outbound, mut frames) = outbound();
        let (channel, _stop) = channel(outbound, Arc::new(|| false));
        serve_update(
            channel,
            apply("update-1", "https://evil.example/manifest.json"),
        )
        .await;
        let drained = drain(&mut frames).await;
        let (stage, message) = terminal(&drained, "update-1");
        assert_eq!(stage, UpdateStage::Failed);
        let message = message.expect("the refusal says why");
        assert!(
            message.contains("is not a same-origin relative path")
                && message.contains("[redacted]"),
            "the Space's path never reaches a report unscrubbed: {message}"
        );
    }

    #[tokio::test]
    async fn an_update_from_an_older_space_or_older_version_is_refused_as_a_downgrade() {
        // Older Space channel version with the same app version (e.g. ch 30 QA Space).
        let (out1, mut frames) = outbound();
        let (mut ch, _stop) = channel(out1, Arc::new(|| false));
        ch.space_channel_version = Some(neha::computer::CHANNEL_VERSION - 1);
        serve_update(
            ch,
            HostFrame::ApplyUpdate {
                request_id: "downgrade-channel".to_owned(),
                target_version: neha::build_info::APP_VERSION.to_owned(),
                target_build_id: Some("legacy-qa".to_owned()),
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("aa".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                install_when_ready: false,
            },
        )
        .await;
        let drained = drain(&mut frames).await;
        let (stage, message) = terminal(&drained, "downgrade-channel");
        assert_eq!(stage, UpdateStage::Failed);
        assert_eq!(
            message.as_deref(),
            Some(neha::computer::UPDATE_DOWNGRADE_REFUSAL)
        );

        // Same Space channel version with a strictly older target app version.
        let (out2, mut frames) = outbound();
        let (ch, _stop) = channel(out2, Arc::new(|| false));
        serve_update(
            ch,
            HostFrame::ApplyUpdate {
                request_id: "downgrade-version".to_owned(),
                target_version: "2025.1.1".to_owned(),
                target_build_id: Some("older-build".to_owned()),
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("bb".repeat(32)),
                desktop_feed_ticket: None,
                install_when_ready: false,
            },
        )
        .await;
        let drained = drain(&mut frames).await;
        let (stage, message) = terminal(&drained, "downgrade-version");
        assert_eq!(stage, UpdateStage::Failed);
        assert_eq!(
            message.as_deref(),
            Some(neha::computer::UPDATE_DOWNGRADE_REFUSAL)
        );
    }

    /// Reads every queued frame.
    async fn drain(frames: &mut mpsc::Receiver<(String, usize)>) -> Vec<(String, usize)> {
        let mut drained = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            drained.push(frame);
        }
        drained
    }

    fn update_stages(frames: &[(String, usize)]) -> Vec<(UpdateStage, Option<String>)> {
        frames
            .iter()
            .filter_map(|(text, _)| serde_json::from_str::<DeviceFrame>(text).ok())
            .filter_map(|frame| match frame {
                DeviceFrame::UpdateProgress { stage, message, .. } => Some((stage, message)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn waiting_for_idle_reports_the_wait_and_fails_at_the_deadline() {
        let poll = Duration::from_millis(10);
        let (outbound, mut frames) = outbound();
        let busy = Arc::new(AtomicBool::new(true));
        let probe = {
            let busy = Arc::clone(&busy);
            Arc::new(move || busy.load(std::sync::atomic::Ordering::SeqCst))
                as Arc<dyn Fn() -> bool + Send + Sync>
        };
        let (channel, _stop) = channel(outbound.clone(), probe);
        let sink = Sink {
            outbound: &outbound,
            request_id: "update-1",
            permit: &channel.permit,
        };
        // Still busy at the deadline: Failed, and the Run is left alone.
        assert!(
            wait_for_idle_and_lock_with_poll(&channel, &sink, Instant::now(), poll)
                .await
                .is_none()
        );
        assert!(busy.load(std::sync::atomic::Ordering::SeqCst));
        // Busy, then idle inside the deadline: the wait keeps the work gate
        // OPEN so in-flight Runs can still call try_start(), reports once, and
        // returns a closed gate once idle.
        tokio::spawn({
            let busy = Arc::clone(&busy);
            let work = Arc::clone(&channel.work);
            async move {
                tokio::time::sleep(poll).await;
                let guard = work
                    .try_start()
                    .expect("work gate must stay open while waiting for active Runs to finish");
                drop(guard);
                tokio::time::sleep(poll * 2).await;
                busy.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let gate = wait_for_idle_and_lock_with_poll(&channel, &sink, deadline, poll)
            .await
            .expect("returns closed gate once idle");
        assert!(
            channel.work.try_start().is_none(),
            "returned gate blocks new work through install and exec"
        );
        drop(gate);
        let drained = drain(&mut frames).await;
        assert_eq!(
            update_stages(&drained),
            vec![
                (UpdateStage::WaitingForIdle, None),
                (
                    UpdateStage::Failed,
                    Some(format!(
                        "an active Run did not finish within {} minutes; nothing was replaced",
                        IDLE_TIMEOUT.as_secs() / 60
                    ))
                ),
                (UpdateStage::WaitingForIdle, None),
            ],
            "one WaitingForIdle report per wait, however long it lasts"
        );
        assert_eq!(IDLE_TIMEOUT.as_secs(), 600);
        // The channel ending stops the wait without another report.
        busy.store(true, std::sync::atomic::Ordering::SeqCst);
        _stop.send_replace(true);
        assert!(
            wait_for_idle_and_lock_with_poll(
                &channel,
                &sink,
                Instant::now() + Duration::from_secs(10),
                poll,
            )
            .await
            .is_none()
        );
        assert!(drain(&mut frames).await.is_empty());
    }

    #[tokio::test]
    async fn waiting_for_idle_includes_every_counted_request() {
        let poll = Duration::from_millis(10);
        let (outbound, _frames) = outbound();
        let (channel, _stop) = channel(outbound, Arc::new(|| false));
        let sink = Sink {
            outbound: &channel.outbound,
            request_id: "update-1",
            permit: &channel.permit,
        };
        let work = channel
            .work
            .try_start()
            .expect("work starts before the update");
        assert!(
            wait_for_idle_and_lock_with_poll(
                &channel,
                &sink,
                Instant::now() + Duration::from_millis(20),
                poll,
            )
            .await
            .is_none()
        );
        drop(work);
        assert!(
            wait_for_idle_and_lock(&channel, &sink, Instant::now() + Duration::from_secs(1))
                .await
                .is_some()
        );
    }

    #[test]
    fn every_manual_reason_names_why() {
        use neha::computer::UpdateUnavailableReason as Reason;
        let sentence = manual_reason(Reason::PackageManager);
        assert_eq!(
            sentence,
            "this Computer cannot update itself: Neha was installed by a package manager, which must update it"
        );
        let sentences: Vec<String> = [
            Reason::ReadOnlyBinary,
            Reason::DevBuild,
            Reason::UnsupportedPlatform,
            Reason::LegacyDaemon,
        ]
        .into_iter()
        .map(manual_reason)
        .collect();
        for sentence in &sentences {
            assert!(
                sentence.starts_with("this Computer cannot update itself: "),
                "{sentence}"
            );
            assert!(sentence.ends_with(['s', 'd', 'e', 'h', 'n']), "{sentence}");
        }
        assert_eq!(
            sentences
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            sentences.len(),
            "every reason reads differently"
        );
    }

    #[test]
    fn desktop_trace_logs_never_contain_the_feed_ticket() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let (outbound, _frames) = outbound();
        let (channel, _stop) = channel(outbound, Arc::new(|| false));
        let request = UpdateRequest::new(
            "update-1".to_owned(),
            "2027.1.1".to_owned(),
            None,
            "/api/computer/update/manifest".to_owned(),
            Some("ab".repeat(32)),
        )
        .unwrap();
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::registry().with(
            json_subscriber::fmt::layer()
                .flatten_event(true)
                .with_writer(log.reopen().unwrap()),
        );
        tracing::subscriber::with_default(subscriber, || {
            super::forward_to_desktop(&channel, &request, Some("secret-feed-ticket"), false, false);
        });
        let written = std::fs::read_to_string(log.path()).unwrap();
        assert!(
            written.contains("computer.update.desktop_requested"),
            "{written}"
        );
        assert!(!written.contains("secret-feed-ticket"), "{written}");
    }

    #[test]
    fn desktop_handoff_omits_unroutable_direct_peer_url_and_ticket() {
        let (outbound, _frames) = outbound();
        let (mut ch, _stop) = channel(outbound, Arc::new(|| false));
        ch.config.space_url = "https://peer-abc.p2p.neha.invalid".to_owned();
        ch.config.space_key = ch.config.space_url.clone();
        let request = UpdateRequest::new(
            "update-p2p".to_owned(),
            "2027.1.1".to_owned(),
            None,
            "/api/computer/update/manifest".to_owned(),
            Some("ab".repeat(32)),
        )
        .unwrap();
        assert!(is_direct_peer_url(ch.config.display_space_url()));
        assert!(!is_direct_peer_url("https://space.example.com"));

        let direct_event = serde_json::to_value(desktop_handoff_event(
            &ch,
            &request,
            Some("ticket-1"),
            true,
            false,
        ))
        .unwrap();
        assert!(direct_event["space_url"].is_null());
        assert!(direct_event["desktop_feed_ticket"].is_null());
        assert!(direct_event.get("auto_install").is_none());

        let normal_event = serde_json::to_value(desktop_handoff_event(
            &ch,
            &request,
            Some("ticket-1"),
            false,
            false,
        ))
        .unwrap();
        assert_eq!(
            normal_event["space_url"].as_str(),
            Some("https://peer-abc.p2p.neha.invalid")
        );
        assert_eq!(
            normal_event["desktop_feed_ticket"].as_str(),
            Some("ticket-1")
        );
        let auto_event = serde_json::to_value(desktop_handoff_event(
            &ch,
            &request,
            Some("ticket-1"),
            false,
            true,
        ))
        .unwrap();
        assert_eq!(auto_event["auto_install"], true);
    }

    #[test]
    fn terminal_progress_releases_the_in_flight_slot_before_queuing() {
        let (outbound, mut frames) = outbound();
        let slot = UpdateSlot::default();
        let first = slot.try_acquire().expect("first update claims the slot");
        {
            let sink = Sink {
                outbound: &outbound,
                request_id: "update-1",
                permit: &first,
            };
            sink.send(UpdateStage::Queued, None, None);
            assert!(
                slot.try_acquire().is_none(),
                "non-terminal progress must keep the update slot busy"
            );
            sink.send(UpdateStage::Failed, None, Some("refused".to_owned()));
        }
        // A follow-up request can claim the slot as soon as the terminal frame
        // is queued, and dropping the first task's permit afterwards must never
        // clobber the second update's busy state.
        let second = slot
            .try_acquire()
            .expect("terminal progress must release the slot before any follow-up sees it");
        drop(first);
        assert!(
            slot.try_acquire().is_none(),
            "dropping a released permit must not clear a later update's slot"
        );
        drop(second);
        assert!(
            slot.try_acquire().is_some(),
            "dropping the active permit frees the slot"
        );
        let mut received = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            received.push(frame);
        }
        let (stage, message) = terminal(&received, "update-1");
        assert_eq!(stage, UpdateStage::Failed);
        assert_eq!(message.as_deref(), Some("refused"));
    }

    #[test]
    fn commit_gate_is_mutually_exclusive_between_commit_and_abort() {
        let commit_first = UpdateCommitGate::default();
        assert!(commit_first.try_commit());
        assert!(!commit_first.try_abort());
        assert!(!commit_first.try_commit());

        let abort_first = UpdateCommitGate::default();
        assert!(abort_first.try_abort());
        assert!(!abort_first.try_commit());
        assert!(!abort_first.try_abort());
    }

    #[tokio::test]
    async fn desktop_remote_install_forwards_progress_and_flushes_restarting_with_ack() {
        let (queue, mut frames) = mpsc::channel(16);
        let (flush_tx, mut flush_rx) = mpsc::unbounded_channel();
        let outbound = Outbound::new(
            queue,
            Arc::new(AtomicUsize::new(0)),
            flush_tx,
            crate::daemon::ChannelTimings::default().write_timeout,
        );
        let (inbound_tx, inbound_rx) = broadcast::channel(64);
        let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let events = Arc::new(std::sync::Mutex::new(Vec::<DesktopControlEvent>::new()));
        let captured_events = Arc::clone(&events);
        let captured_order = Arc::clone(&order);
        let desktop_event: super::DesktopEventSink = Arc::new(move |event| {
            if matches!(event, DesktopControlEvent::DesktopUpdateAck { .. }) {
                captured_order.lock().unwrap().push("ack");
            }
            captured_events.lock().unwrap().push(event);
        });
        let (mut channel, _stop) = channel(outbound.clone(), Arc::new(|| false));
        channel.desktop_managed = true;
        channel.desktop_inbound = Some(inbound_rx);
        channel.desktop_event = Some(desktop_event);

        let task = tokio::spawn(super::serve_update(
            channel,
            HostFrame::ApplyUpdate {
                request_id: "update-remote".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: None,
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                install_when_ready: true,
            },
        ));

        inbound_tx
            .send(DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-remote".to_owned(),
                stage: UpdateStage::Downloading,
                progress_pct: Some(42),
                message: Some("fetching".to_owned()),
            })
            .unwrap();
        inbound_tx
            .send(DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-remote".to_owned(),
                stage: UpdateStage::Restarting,
                progress_pct: None,
                message: None,
            })
            .unwrap();

        let flush_order = Arc::clone(&order);
        let flush_handle = tokio::spawn(async move {
            while let Some(ack) = flush_rx.recv().await {
                flush_order.lock().unwrap().push("flush");
                let _ = ack.send(());
            }
        });
        let ack_seen = Arc::clone(&events);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if ack_seen
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|event| matches!(event, DesktopControlEvent::DesktopUpdateAck { .. }))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the update flushes and emits the restart receipt");
        tokio::task::yield_now().await;
        assert!(
            !task.is_finished(),
            "the daemon keeps listening after Restarting so a pre-stop failure still reaches the Space"
        );

        // The installer failed before the daemon was stopped: the shell's
        // Failed report is forwarded, scrubbed, flushed, and ends the task.
        inbound_tx
            .send(DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-remote".to_owned(),
                stage: UpdateStage::Failed,
                progress_pct: None,
                message: Some("installer failed at /home/ada/Neha-Setup-0.2.1.exe".to_owned()),
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("the update task ends after the terminal report")
            .expect("the update task does not panic");
        flush_handle.abort();

        let mut received = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            received.push(frame);
        }
        let progress = received
            .iter()
            .filter_map(|(text, _)| serde_json::from_str::<DeviceFrame>(text).ok())
            .filter_map(|frame| match frame {
                DeviceFrame::UpdateProgress {
                    request_id,
                    stage,
                    progress_pct,
                    message,
                } if request_id == "update-remote" => Some((stage, progress_pct, message)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            progress,
            vec![
                (UpdateStage::Queued, None, None),
                (
                    UpdateStage::Downloading,
                    Some(42),
                    Some("fetching".to_owned())
                ),
                (UpdateStage::Restarting, None, None),
                (
                    UpdateStage::Failed,
                    None,
                    Some("installer failed at [redacted]".to_owned())
                ),
            ]
        );
        let order = order.lock().unwrap();
        assert_eq!(order.iter().filter(|step| **step == "ack").count(), 1);
        let ack_index = order.iter().position(|step| *step == "ack").unwrap();
        assert!(
            order[..ack_index].contains(&"flush"),
            "the restart frame flushes before the ack: {order:?}"
        );
        let events = events.lock().unwrap();
        assert!(matches!(
            events.first(),
            Some(DesktopControlEvent::DesktopUpdate {
                request_id,
                auto_install: true,
                ..
            }) if request_id.as_str() == "update-remote"
        ));
        assert!(matches!(
            events.last(),
            Some(DesktopControlEvent::DesktopUpdateAck { request_id })
                if request_id.as_str() == "update-remote"
        ));
    }

    #[tokio::test]
    async fn desktop_remote_install_ends_cleanly_when_the_channel_stops_after_restarting() {
        let (queue, mut frames) = mpsc::channel(16);
        let (flush_tx, mut flush_rx) = mpsc::unbounded_channel();
        let outbound = Outbound::new(
            queue,
            Arc::new(AtomicUsize::new(0)),
            flush_tx,
            crate::daemon::ChannelTimings::default().write_timeout,
        );
        let (inbound_tx, inbound_rx) = broadcast::channel(64);
        let (mut channel, stop_tx) = channel(outbound.clone(), Arc::new(|| false));
        channel.desktop_managed = true;
        channel.desktop_inbound = Some(inbound_rx);
        let events = Arc::new(std::sync::Mutex::new(Vec::<DesktopControlEvent>::new()));
        let captured = Arc::clone(&events);
        channel.desktop_event = Some(Arc::new(move |event| captured.lock().unwrap().push(event)));

        let task = tokio::spawn(super::serve_update(
            channel,
            HostFrame::ApplyUpdate {
                request_id: "update-stop".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: None,
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                install_when_ready: true,
            },
        ));
        let flushes = tokio::spawn(async move {
            while let Some(ack) = flush_rx.recv().await {
                let _ = ack.send(());
            }
        });
        inbound_tx
            .send(DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-stop".to_owned(),
                stage: UpdateStage::Restarting,
                progress_pct: None,
                message: None,
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|event| matches!(event, DesktopControlEvent::DesktopUpdateAck { .. }))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the restart receipt arrives");
        // The normal path: quiesce stops the daemon, which ends the task with
        // no extra progress frame.
        stop_tx.send_replace(true);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("the stopped channel ends the update task")
            .expect("the update task does not panic");
        flushes.abort();
        let mut stages = Vec::new();
        while let Ok((text, _)) = frames.try_recv() {
            if let Ok(DeviceFrame::UpdateProgress { stage, .. }) = serde_json::from_str(&text) {
                stages.push(stage);
            }
        }
        assert_eq!(
            stages,
            vec![UpdateStage::Queued, UpdateStage::Restarting],
            "stopping after the restart receipt reports nothing more"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn desktop_remote_install_after_ack_never_reports_timeout_or_rolls_back_progress() {
        let (queue, mut frames) = mpsc::channel(16);
        let (flush_tx, mut flush_rx) = mpsc::unbounded_channel();
        let outbound = Outbound::new(
            queue,
            Arc::new(AtomicUsize::new(0)),
            flush_tx,
            crate::daemon::ChannelTimings::default().write_timeout,
        );
        let (inbound_tx, inbound_rx) = broadcast::channel(64);
        let (mut channel, _stop) = channel(outbound.clone(), Arc::new(|| false));
        channel.desktop_managed = true;
        channel.desktop_inbound = Some(inbound_rx);
        let events = Arc::new(std::sync::Mutex::new(Vec::<DesktopControlEvent>::new()));
        let captured = Arc::clone(&events);
        channel.desktop_event = Some(Arc::new(move |event| captured.lock().unwrap().push(event)));

        let task = tokio::spawn(super::serve_update(
            channel,
            HostFrame::ApplyUpdate {
                request_id: "update-deadline".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: None,
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                install_when_ready: true,
            },
        ));
        let flushes = tokio::spawn(async move {
            while let Some(ack) = flush_rx.recv().await {
                let _ = ack.send(());
            }
        });
        inbound_tx
            .send(DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-deadline".to_owned(),
                stage: UpdateStage::Restarting,
                progress_pct: None,
                message: None,
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|event| matches!(event, DesktopControlEvent::DesktopUpdateAck { .. }))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the restart receipt arrives");

        // A late non-terminal report after Restarting must not roll the Space
        // back from Restarting, and reaching the deadline must not emit Failed.
        inbound_tx
            .send(DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-deadline".to_owned(),
                stage: UpdateStage::Downloading,
                progress_pct: Some(80),
                message: None,
            })
            .unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(super::DESKTOP_REMOTE_INSTALL_TIMEOUT + Duration::from_secs(1)).await;
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("the acknowledged install ends at the deadline without a failure report")
            .expect("the update task does not panic");
        flushes.abort();
        let mut stages = Vec::new();
        while let Ok((text, _)) = frames.try_recv() {
            if let Ok(DeviceFrame::UpdateProgress { stage, .. }) = serde_json::from_str(&text) {
                stages.push(stage);
            }
        }
        assert_eq!(
            stages,
            vec![UpdateStage::Queued, UpdateStage::Restarting],
            "a late non-terminal report after the restart receipt is ignored"
        );
    }

    #[tokio::test]
    async fn a_full_outbound_queue_flushes_and_retries_a_reliable_stage_once() {
        let (queue, mut frames) = mpsc::channel(1);
        let (flush_tx, mut flush_rx) = mpsc::unbounded_channel();
        let outbound = Outbound::new(
            queue,
            Arc::new(AtomicUsize::new(0)),
            flush_tx,
            crate::daemon::ChannelTimings::default().write_timeout,
        );
        let slot = UpdateSlot::default();
        let permit = slot.try_acquire().expect("a fresh update slot is free");
        let sink = Sink {
            outbound: &outbound,
            request_id: "update-full",
            permit: &permit,
        };
        assert!(sink.send(UpdateStage::Queued, None, None));
        assert!(
            !sink.send(UpdateStage::Restarting, None, None),
            "the one-slot queue is full"
        );
        let drain = tokio::spawn(async move {
            let ack = flush_rx.recv().await.expect("a flush request");
            let mut drained = Vec::new();
            while let Ok(frame) = frames.try_recv() {
                drained.push(frame);
            }
            let _ = ack.send(());
            (drained, frames)
        });
        send_reliably(
            &sink,
            &outbound,
            UpdateStage::Restarting,
            None,
            Some("restarting".to_owned()),
        )
        .await;
        let (drained, mut frames) = drain.await.unwrap();
        assert_eq!(
            drained
                .iter()
                .filter_map(|(text, _)| serde_json::from_str::<DeviceFrame>(text).ok())
                .collect::<Vec<_>>(),
            vec![DeviceFrame::UpdateProgress {
                request_id: "update-full".to_owned(),
                stage: UpdateStage::Queued,
                progress_pct: None,
                message: None,
            }]
        );
        let retried = frames.try_recv().expect("the retried restart frame");
        let retried: DeviceFrame = serde_json::from_str(&retried.0).unwrap();
        assert_eq!(
            retried,
            DeviceFrame::UpdateProgress {
                request_id: "update-full".to_owned(),
                stage: UpdateStage::Restarting,
                progress_pct: None,
                message: Some("restarting".to_owned()),
            }
        );
    }
}
