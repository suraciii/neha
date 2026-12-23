//! The upgraded WebSocket tunnel between a client and a Space.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hyper::upgrade::OnUpgrade as HyperOnUpgrade;
use hyper::upgrade::Upgraded;
use hyper_util::rt::tokio::WithTokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

/// Lock-free shared last-activity timestamp for both halves of a WebSocket
/// tunnel, so active data chunks neither churn Tokio's timer wheel nor wake
/// the opposite copy direction.
pub(super) struct TunnelActivity {
    origin: Instant,
    last_nanos: AtomicU64,
}

impl TunnelActivity {
    pub(super) fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_nanos: AtomicU64::new(0),
        }
    }

    fn touch(&self) {
        let elapsed = u64::try_from(
            Instant::now()
                .saturating_duration_since(self.origin)
                .as_nanos(),
        )
        .unwrap_or(u64::MAX);
        self.last_nanos.fetch_max(elapsed, Ordering::Relaxed);
    }

    fn last(&self) -> Instant {
        self.origin + Duration::from_nanos(self.last_nanos.load(Ordering::Relaxed))
    }
}

const TUNNEL_BUFFER: usize = 16 * 1024;

/// How long shutdown waits for a tunnel to reach a WebSocket frame boundary
/// and write its close frame. A frame that cannot finish in this window ends
/// the connection without a close frame instead of corrupting the frame.
pub(super) const TUNNEL_CLOSE_GRACE: Duration = Duration::from_secs(1);
/// `RFC 6455` close frame: FIN plus opcode 8, a two-byte payload, and the
/// standard `1012` (`Service Restart`) status code. It may only start a fresh
/// frame, so [`copy_to_client`] waits for a frame boundary first.
const WS_RESTART_CLOSE_FRAME: [u8; 4] = [0x88, 0x02, 0x03, 0xF4];

type BoxRead = Pin<Box<dyn AsyncRead + Send>>;
type BoxWrite = Pin<Box<dyn AsyncWrite + Send>>;

pub(super) async fn tunnel(
    client: HyperOnUpgrade,
    backend: HyperOnUpgrade,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()> {
    let (client, backend) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(client, backend)
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "WebSocket upgrade timeout"))?;
    let client = client.map_err(|error| std::io::Error::other(error.to_string()))?;
    let backend = backend.map_err(|error| std::io::Error::other(error.to_string()))?;
    let (mut client_read, mut client_write) = upgraded_io(client)?;
    let (mut backend_read, mut backend_write) = upgraded_io(backend)?;
    let activity = Arc::new(TunnelActivity::new());
    let mut frames = FrameProgress::default();
    let outcome = {
        let to_backend = copy_direction(
            &mut client_read,
            &mut backend_write,
            idle_timeout,
            Arc::clone(&activity),
        );
        let to_client = copy_to_client(
            &mut backend_read,
            &mut client_write,
            &mut frames,
            &mut shutdown,
            idle_timeout,
            activity,
        );
        tokio::select! {
            result = to_backend => TunnelOutcome::Ended(result),
            result = to_client => match result {
                Ok(CopyOutcome::Ended) => TunnelOutcome::Ended(Ok(())),
                Ok(CopyOutcome::Close(close_started)) => TunnelOutcome::Shutdown { close_started },
                Err(error) => TunnelOutcome::Ended(Err(error)),
            },
        }
    };
    match outcome {
        TunnelOutcome::Ended(result) => result,
        TunnelOutcome::Shutdown { close_started } => {
            // The listener is being replaced. A standard `1012` tells the
            // client to reconnect to the new Pod instead of treating the drop
            // as a failed connection, unless the Space already sent a Close.
            if !frames.close_sent() {
                client_write.write_all(&WS_RESTART_CLOSE_FRAME).await?;
                client_write.flush().await?;
            }
            // Half-close and drain briefly so active client writers finish
            // reading the `1012` frame instead of hitting a Linux TCP RST.
            let _ = client_write.shutdown().await;
            drop(backend_read);
            drop(backend_write);
            let deadline = close_started + TUNNEL_CLOSE_GRACE;
            let mut discard = [0_u8; 1024];
            while Instant::now() < deadline {
                match tokio::time::timeout_at(deadline, client_read.read(&mut discard)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                    Ok(Ok(_)) => {}
                }
            }
            Ok(())
        }
    }
}

enum TunnelOutcome {
    Ended(std::io::Result<()>),
    Shutdown { close_started: Instant },
}

/// Tracks WebSocket frame boundaries and server-sent Close frames on the
/// Space→client byte stream.
///
/// The tunnel forwards frames as opaque bytes, but it must know where a frame
/// ends before injecting a close frame: close bytes written inside another
/// frame are read as message payload and corrupt the stream, and a duplicate
/// close frame must not follow one the Space already sent.
#[derive(Default)]
pub(super) struct FrameProgress {
    state: FrameState,
    close_sent: bool,
}

#[derive(Default)]
enum FrameState {
    /// No frame bytes are outstanding; a close frame may start now.
    #[default]
    Boundary,
    /// Collecting a frame header (2..=14 bytes: base + extended length + mask).
    Header {
        bytes: [u8; 14],
        len: u8,
        needed: Option<u8>,
    },
    /// Forwarding the rest of a frame's payload.
    Payload { remaining: u64 },
}

impl FrameProgress {
    pub(super) fn at_boundary(&self) -> bool {
        matches!(self.state, FrameState::Boundary)
    }

    pub(super) fn close_sent(&self) -> bool {
        self.close_sent
    }

    /// Maximum bytes that may be read without ever crossing into the next frame.
    pub(super) fn bytes_until_boundary(&self) -> usize {
        match self.state {
            FrameState::Boundary => 0,
            FrameState::Header { needed: None, .. } => 1,
            FrameState::Header {
                len,
                needed: Some(needed),
                ..
            } => usize::from(needed - len),
            FrameState::Payload { remaining } => {
                usize::try_from(remaining.min(TUNNEL_BUFFER as u64))
                    .expect("a bounded read length fits usize")
            }
        }
    }

    /// Advances over one already-forwarded chunk of the Space→client stream.
    pub(super) fn advance(&mut self, mut bytes: &[u8]) {
        loop {
            match self.state {
                FrameState::Boundary => {
                    let Some((&first, rest)) = bytes.split_first() else {
                        return;
                    };
                    bytes = rest;
                    let mut header = [0_u8; 14];
                    header[0] = first;
                    self.state = FrameState::Header {
                        bytes: header,
                        len: 1,
                        needed: None,
                    };
                }
                FrameState::Header {
                    bytes: mut header,
                    mut len,
                    mut needed,
                } => {
                    if needed.is_none() {
                        let Some((&second, rest)) = bytes.split_first() else {
                            return;
                        };
                        header[1] = second;
                        len = 2;
                        bytes = rest;
                        let base: u8 = match second & 0x7f {
                            126 => 4,
                            127 => 10,
                            _ => 2,
                        };
                        let masked = second & 0x80 != 0;
                        needed = Some(base + if masked { 4 } else { 0 });
                    }
                    let needed_len = needed.expect("header length determined after byte 2");
                    let missing = usize::from(needed_len - len);
                    let take = missing.min(bytes.len());
                    let start = usize::from(len);
                    header[start..start + take].copy_from_slice(&bytes[..take]);
                    len += u8::try_from(take).expect("header slice fits in 14 bytes");
                    bytes = &bytes[take..];
                    if len < needed_len {
                        self.state = FrameState::Header {
                            bytes: header,
                            len,
                            needed: Some(needed_len),
                        };
                        return;
                    }
                    if header[0] & 0x0f == 0x8 {
                        self.close_sent = true;
                    }
                    let payload = match header[1] & 0x7f {
                        126 => u64::from(u16::from_be_bytes([header[2], header[3]])),
                        127 => {
                            let mut length = [0_u8; 8];
                            length.copy_from_slice(&header[2..10]);
                            u64::from_be_bytes(length)
                        }
                        single => u64::from(single),
                    };
                    self.state = if payload == 0 {
                        FrameState::Boundary
                    } else {
                        FrameState::Payload { remaining: payload }
                    };
                }
                FrameState::Payload { mut remaining } => {
                    if bytes.is_empty() {
                        return;
                    }
                    let take = usize::try_from(remaining.min(bytes.len() as u64))
                        .expect("a consumed payload chunk fits the buffer");
                    remaining -= take as u64;
                    bytes = &bytes[take..];
                    self.state = if remaining == 0 {
                        FrameState::Boundary
                    } else {
                        FrameState::Payload { remaining }
                    };
                }
            }
        }
    }
}

/// How the Space→client copy ended.
#[derive(Debug)]
pub(super) enum CopyOutcome {
    /// The Space closed its side of the tunnel.
    Ended,
    /// Shutdown arrived with the copy on a WebSocket frame boundary.
    Close(Instant),
}

/// Copies the Space's bytes to the client until the connection ends, the idle
/// timeout expires, or shutdown can close the tunnel at a frame boundary.
///
/// A close frame may only start a fresh WebSocket frame. When a frame is in
/// flight the copy reads at most [`FrameProgress::bytes_until_boundary`] bytes
/// per iteration so zero bytes of a subsequent frame are forwarded past the
/// boundary; the caller bounds the wait with [`TUNNEL_CLOSE_GRACE`].
pub(super) async fn copy_to_client<R, W>(
    reader: &mut R,
    writer: &mut W,
    frames: &mut FrameProgress,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    idle_timeout: Duration,
    activity: Arc<TunnelActivity>,
) -> std::io::Result<CopyOutcome>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; TUNNEL_BUFFER];
    let mut close_started: Option<Instant> = None;
    let idle = tokio::time::sleep_until(activity.last() + idle_timeout);
    tokio::pin!(idle);
    loop {
        if close_started.is_none() && *shutdown.borrow() {
            close_started = Some(Instant::now());
        }
        if let Some(started) = close_started
            && frames.at_boundary()
        {
            return Ok(CopyOutcome::Close(started));
        }
        if close_started.is_some() {
            // Finish only the frame in flight without reading into the next one.
            let limit = frames.bytes_until_boundary();
            let read = reader.read(&mut buffer[..limit]).await?;
            if read == 0 {
                return Ok(CopyOutcome::Ended);
            }
            activity.touch();
            writer.write_all(&buffer[..read]).await?;
            writer.flush().await?;
            frames.advance(&buffer[..read]);
            continue;
        }
        tokio::select! {
            result = reader.read(&mut buffer) => {
                let read = result?;
                if read == 0 {
                    return Ok(CopyOutcome::Ended);
                }
                activity.touch();
                writer.write_all(&buffer[..read]).await?;
                writer.flush().await?;
                frames.advance(&buffer[..read]);
            }
            // `changed` only wakes the copy; the loop head adopts the flag so
            // no `watch::Ref` is held across an await in this `Send` future.
            result = shutdown.changed() => {
                if result.is_err() {
                    close_started = Some(Instant::now());
                }
            }
            () = &mut idle => {
                let next_deadline = activity.last() + idle_timeout;
                if Instant::now() >= next_deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "WebSocket idle timeout",
                    ));
                }
                idle.as_mut().reset(next_deadline);
            }
        }
    }
}

/// Wraps any upgraded stream as Tokio I/O.
///
/// `Upgraded` already rewinds bytes Hyper buffered before the upgrade and
/// implements Hyper I/O traits for both plain TCP and TLS connections, so the
/// same tunnel code carries WebSockets over local HTTP and cross-pool HTTPS.
fn upgraded_io(upgraded: Upgraded) -> std::io::Result<(BoxRead, BoxWrite)> {
    let (read, write) = tokio::io::split(WithTokioIo::new(upgraded));
    Ok((Box::pin(read), Box::pin(write)))
}

async fn copy_direction<R, W>(
    reader: &mut R,
    writer: &mut W,
    idle_timeout: Duration,
    activity: Arc<TunnelActivity>,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; TUNNEL_BUFFER];
    let idle = tokio::time::sleep_until(activity.last() + idle_timeout);
    tokio::pin!(idle);
    loop {
        tokio::select! {
            result = reader.read(&mut buffer) => {
                let read = result?;
                if read == 0 {
                    return Ok(());
                }
                activity.touch();
                writer.write_all(&buffer[..read]).await?;
                writer.flush().await?;
            }
            () = &mut idle => {
                let next_deadline = activity.last() + idle_timeout;
                if Instant::now() >= next_deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "WebSocket idle timeout",
                    ));
                }
                idle.as_mut().reset(next_deadline);
            }
        }
    }
}
