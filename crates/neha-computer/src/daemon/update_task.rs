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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use neha::computer::{ComputerUpdateCapability, UpdateStage, UpdateUnavailableReason};
use tokio::sync::{mpsc, oneshot, watch};

use super::channel::{OUTBOUND_QUEUE_BYTES, flush_answers, release_bytes, within_byte_budget};
use super::config::Config;
use super::update_engine::{
    IDLE_TIMEOUT, Progress, ProgressSink, SpaceSource, UpdateEngine, UpdateError, UpdateRequest,
    exec_into_current, restart_failed,
};
use crate::{DeviceFrame, HostFrame};

/// How often an update waiting for Runs looks again.
const IDLE_POLL: Duration = Duration::from_millis(500);

/// Where an update task queues its frames toward the Space.
#[derive(Clone)]
pub(super) struct Outbound {
    queue: mpsc::Sender<(String, usize)>,
    bytes: Arc<AtomicUsize>,
    flush: mpsc::UnboundedSender<oneshot::Sender<()>>,
}

impl Outbound {
    pub(super) fn new(
        queue: mpsc::Sender<(String, usize)>,
        bytes: Arc<AtomicUsize>,
        flush: mpsc::UnboundedSender<oneshot::Sender<()>>,
    ) -> Self {
        Self {
            queue,
            bytes,
            flush,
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
        flush_answers(&self.flush).await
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
        self.send(progress.stage, progress.progress_pct, progress.message);
    }
}

impl Sink<'_> {
    fn send(&self, stage: UpdateStage, progress_pct: Option<u8>, message: Option<String>) {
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
        });
    }
}

/// Serves one `ApplyUpdate` frame until it reports a terminal stage or the
/// executable is replaced out from under the task.
pub(super) async fn serve_update(channel: UpdateChannel, frame: HostFrame) {
    let HostFrame::ApplyUpdate {
        request_id,
        target_version,
        target_build_id,
        manifest_path,
        expected_sha256,
        desktop_feed_ticket,
    } = frame
    else {
        return;
    };
    let outbound = channel.outbound.clone();
    let sink = Sink {
        outbound: &outbound,
        request_id: &request_id,
        permit: &channel.permit,
    };
    let failed = |sink: &Sink<'_>, message: &str| {
        sink.send(UpdateStage::Failed, None, Some(scrub(message)));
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
    match super::update::detect_update_capability_with_trust(trust.trust_space_builds) {
        ComputerUpdateCapability::DesktopApp => {
            let bound = desktop_feed_ticket.is_some() && request.expected_sha256.is_some();
            forward_to_desktop(&channel, &request, desktop_feed_ticket.as_deref());
            if bound {
                sink.send(
                    UpdateStage::Installing,
                    None,
                    Some(
                        "handed off to the Desktop shell; it verifies the package before offering installation"
                            .to_owned(),
                    ),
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
    let _update_gate = channel.work.update().await;
    let deadline = Instant::now() + IDLE_TIMEOUT;
    if !wait_for_idle(&channel, &sink, deadline).await {
        return;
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
    let mut cancelled_stop = channel.stop.clone();
    let cancelled = async move {
        let _ = cancelled_stop.changed().await;
    };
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
    // A Run may have started while the download ran; the swap waits for it
    // the same way, inside the same deadline.
    if !wait_for_idle(&channel, &sink, deadline).await {
        return;
    }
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
    let installed = match engine.install(prepared, &request) {
        Ok(installed) => installed,
        Err(error) => return failed(&sink, &error.to_string()),
    };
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

/// Waits until no Run is active, up to `deadline`, without ending one.
///
/// Reports `WaitingForIdle` while it waits and `Failed` when the deadline
/// passes. Returns `false` when the update must stop (deadline or channel
/// end) and `true` when the Computer is idle.
async fn wait_for_idle(channel: &UpdateChannel, sink: &Sink<'_>, deadline: Instant) -> bool {
    let mut stop = channel.stop.clone();
    let mut reported = false;
    loop {
        // A channel that already ended hears nothing more.
        if !matches!(stop.has_changed(), Ok(false)) {
            return false;
        }
        if !(channel.busy)() && channel.work.is_idle() {
            return true;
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
            return false;
        }
        tokio::select! {
            biased;
            _ = stop.changed() => return false,
            () = tokio::time::sleep(IDLE_POLL) => {}
        }
    }
}

/// Tells the Desktop shell, which reads this daemon's stderr, to update.
fn forward_to_desktop(
    channel: &UpdateChannel,
    request: &UpdateRequest,
    desktop_feed_ticket: Option<&str>,
) {
    // stdout is the Desktop-managed child's private control pipe. The shell
    // intercepts this line before forwarding stdout, so the short-lived ticket
    // never enters stderr or the Desktop log. stderr carries only redacted
    // diagnostics for a person reading logs.
    let event = serde_json::json!({
        "service": "neha-computer",
        "target": "neha::computer",
        "event": "computer.update.desktop",
        "space_key": channel.config.space_key,
        "computer_id": channel.config.computer,
        "space_url": channel.config.display_space_url(),
        "request_id": request.request_id,
        "target_version": request.target_version,
        "target_build_id": request.target_build_id,
        "manifest_path": request.manifest_path,
        "expected_sha256": request.expected_sha256,
        "desktop_feed_ticket": desktop_feed_ticket,
    });
    println!("{event}");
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

    use tokio::sync::mpsc;

    use super::{
        IDLE_POLL, IDLE_TIMEOUT, Outbound, Sink, UpdateChannel, UpdateRequest, UpdateSlot,
        manual_reason, serve_update, wait_for_idle,
    };
    use crate::daemon::test_support::config;
    use crate::{DeviceFrame, HostFrame, UpdateStage};

    fn outbound() -> (Outbound, mpsc::Receiver<(String, usize)>) {
        let (queue, receiver) = mpsc::channel(16);
        let (flush, _) = mpsc::unbounded_channel();
        (
            Outbound::new(queue, Arc::new(AtomicUsize::new(0)), flush),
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
        assert!(!wait_for_idle(&channel, &sink, Instant::now()).await);
        assert!(busy.load(std::sync::atomic::Ordering::SeqCst));
        // Busy, then idle inside the deadline: the wait is reported once and
        // ends when the Run ends.
        tokio::spawn({
            let busy = Arc::clone(&busy);
            async move {
                tokio::time::sleep(IDLE_POLL * 3).await;
                busy.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(wait_for_idle(&channel, &sink, deadline).await);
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
        assert!(!wait_for_idle(&channel, &sink, Instant::now() + Duration::from_secs(10)).await);
        assert!(drain(&mut frames).await.is_empty());
    }

    #[tokio::test]
    async fn waiting_for_idle_includes_every_counted_request() {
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
        assert!(!wait_for_idle(&channel, &sink, Instant::now() + Duration::from_millis(20)).await);
        drop(work);
        assert!(wait_for_idle(&channel, &sink, Instant::now() + Duration::from_secs(1)).await);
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
            super::forward_to_desktop(&channel, &request, Some("secret-feed-ticket"));
        });
        let written = std::fs::read_to_string(log.path()).unwrap();
        assert!(
            written.contains("computer.update.desktop_requested"),
            "{written}"
        );
        assert!(!written.contains("secret-feed-ticket"), "{written}");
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
}
