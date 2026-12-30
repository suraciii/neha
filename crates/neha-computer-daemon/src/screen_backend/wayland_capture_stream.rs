//! One task owns both the portal grant and its PipeWire stream. A capture
//! waits only for its share of the frame budget; a dropped reply or timeout
//! leaves the caller free to use the Screenshot portal.

use std::sync::Arc;
use std::time::Duration;

use ashpd::PortalError;
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType, Streams,
};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout, timeout_at};

use super::wayland::SESSION_TIMEOUT;
use super::wayland_capture::{
    load_restore_token, remove_restore_token, restore_token_path, store_restore_token,
};
use super::wayland_pipewire::{self, CaptureStream, RawFrame, StreamState};

const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_BACKOFF: Duration = Duration::from_secs(300);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(750);

type CaptureRequest = oneshot::Sender<Arc<RawFrame>>;

#[derive(Clone)]
pub(super) struct CaptureStreams(mpsc::Sender<CaptureRequest>);

impl CaptureStreams {
    pub(super) fn channel() -> (Self, mpsc::Receiver<CaptureRequest>) {
        let (sender, receiver) = mpsc::channel(1);
        (Self(sender), receiver)
    }

    pub(super) async fn frame(&self, wait: Duration) -> Option<Arc<RawFrame>> {
        timeout(wait, async {
            let (reply, response) = oneshot::channel();
            self.0.send(reply).await.ok()?;
            response.await.ok()
        })
        .await
        .ok()
        .flatten()
    }
}

pub(super) async fn run(mut requests: mpsc::Receiver<CaptureRequest>) {
    let mut retry_at = Instant::now();
    while let Some(request) = requests.recv().await {
        if request.is_closed() || Instant::now() < retry_at {
            continue;
        }
        if !wayland_pipewire::library_ready() {
            tracing::warn!("PipeWire unavailable; using portal screenshots");
            return;
        }
        match serve_stream(request, &mut requests).await {
            Ok(()) => (),
            Err(OpenError::Portal(
                ashpd::Error::Response(ResponseError::Cancelled)
                | ashpd::Error::Portal(PortalError::Cancelled(_) | PortalError::NotAllowed(_)),
            )) => {
                // A denial is not a transient transport failure. Closing the
                // channel prevents subsequent frames from reopening the dialog.
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "Wayland stream unavailable; using portal screenshots");
                retry_at = Instant::now() + RETRY_BACKOFF;
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum OpenError {
    #[error("{0}")]
    Portal(#[from] ashpd::Error),
    #[error("the ScreenCast request timed out")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("{0}")]
    Stream(String),
}

/// A frame timeout does not dismiss a person's chooser. Keep listening for
/// the grant so later frames can use it without requesting access again.
async fn serve_stream(
    request: CaptureRequest,
    requests: &mut mpsc::Receiver<CaptureRequest>,
) -> Result<(), OpenError> {
    let deadline = Instant::now() + SESSION_TIMEOUT;
    let portal = timeout_at(deadline, Screencast::new()).await??;
    let path = restore_token_path().filter(|_| portal.version() >= 4);
    let mut token = path.as_deref().and_then(load_restore_token);
    loop {
        let session = timeout_at(deadline, portal.create_session(Default::default())).await??;
        let result = timeout_at(
            deadline,
            select_monitor(&portal, &session, token.as_deref()),
        )
        .await;
        let streams = match result {
            Ok(Ok(streams)) => streams,
            Err(error) => {
                close(&session).await;
                return Err(error.into());
            }
            Ok(Err(error)) => {
                close(&session).await;
                if token.take().is_none() || !stale_grant(&error) {
                    return Err(error.into());
                }
                if let Some(path) = path.as_deref() {
                    remove_restore_token(path);
                }
                continue;
            }
        };
        if let Some(path) = path.as_deref() {
            match streams.restore_token() {
                Some(next) if Some(next) != token.as_deref() => {
                    if let Err(error) = store_restore_token(path, next) {
                        tracing::warn!(%error, "could not save the ScreenCast grant");
                    }
                }
                None if token.is_some() => remove_restore_token(path),
                _ => (),
            }
        }
        let result = consume(&portal, &session, &streams, request, requests).await;
        close(&session).await;
        return result;
    }
}

fn stale_grant(error: &ashpd::Error) -> bool {
    matches!(
        error,
        ashpd::Error::Response(ResponseError::Other)
            | ashpd::Error::Portal(PortalError::InvalidArgument(_) | PortalError::NotFound(_))
    )
}

async fn close(session: &Session<Screencast>) {
    let _ = timeout(CLOSE_TIMEOUT, session.close()).await;
}

async fn select_monitor(
    portal: &Screencast,
    session: &Session<Screencast>,
    token: Option<&str>,
) -> Result<Streams, ashpd::Error> {
    let mut options = SelectSourcesOptions::default()
        .set_sources(SourceType::MONITOR)
        .set_multiple(false)
        .set_cursor_mode(CursorMode::HIDDEN);
    if portal.version() >= 4 {
        options = options.set_persist_mode(PersistMode::ExplicitlyRevoked);
        if let Some(token) = token {
            options = options.set_restore_token(token);
        }
    }
    portal.select_sources(session, options).await?.response()?;
    portal
        .start(session, None, Default::default())
        .await?
        .response()
}

async fn consume(
    portal: &Screencast,
    session: &Session<Screencast>,
    streams: &Streams,
    first: CaptureRequest,
    requests: &mut mpsc::Receiver<CaptureRequest>,
) -> Result<(), OpenError> {
    let [monitor] = streams.streams() else {
        return Err(OpenError::Stream("expected a single monitor".into()));
    };
    let node_id = monitor.pipe_wire_node_id();
    // The portal reports an optional logical size, not the pixel dimensions.
    let hint = monitor
        .size()
        .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)));
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let stream = timeout_at(deadline, async {
        let fd = portal
            .open_pipe_wire_remote(session, OpenPipeWireRemoteOptions::default())
            .await?;
        tokio::task::spawn_blocking(move || CaptureStream::connect(fd, node_id, hint))
            .await
            .map_err(|e| OpenError::Stream(e.to_string()))?
            .map_err(OpenError::Stream)
    })
    .await??;
    let result = frames(&stream, first, requests, deadline).await;
    // Stopping the PipeWire thread loop may block; the portal also serves input.
    let _ = tokio::task::spawn_blocking(move || drop(stream)).await;
    result
}

async fn frames(
    stream: &CaptureStream,
    first: CaptureRequest,
    requests: &mut mpsc::Receiver<CaptureRequest>,
    deadline: Instant,
) -> Result<(), OpenError> {
    let wait = deadline.saturating_duration_since(Instant::now());
    let frame = stream
        .wait_first_frame(wait)
        .await
        .map_err(OpenError::Stream)?;
    let _ = first.send(frame);
    while let Ok(Some(request)) = timeout(IDLE_TIMEOUT, requests.recv()).await {
        match stream.state() {
            StreamState::Frame(frame) => {
                let _ = request.send(frame);
            }
            StreamState::Waiting => continue,
            StreamState::Failed(reason) => return Err(OpenError::Stream(reason)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_or_disallowed_request_never_retries_without_the_grant() {
        assert!(!stale_grant(&ashpd::Error::Response(
            ResponseError::Cancelled
        )));
        assert!(!stale_grant(&ashpd::Error::Portal(
            PortalError::NotAllowed(String::new())
        )));
        assert!(stale_grant(&ashpd::Error::Portal(
            PortalError::InvalidArgument(String::new())
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn fallback_has_a_deadline_even_when_an_earlier_request_stalls() {
        let (streams, _stalled) = CaptureStreams::channel();
        let wait = Duration::from_secs(2);
        let start = Instant::now();
        let (first, queued) = tokio::join!(streams.frame(wait), streams.frame(wait));
        assert!(first.is_none() && queued.is_none());
        assert_eq!(start.elapsed(), wait);
    }
}
