//! Native capture may stall waiting for the desktop.
//! A disposable Neha process owns the connection. Its only input is a request
//! for another screenshot. Dropping the viewer kills a pending capture too.
use std::io;
use std::io::{Read, Write};
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::process::Command;

use super::LocalScreen;
use super::rfb;
use crate::Picture;
use crate::picture::{MAX_EDGE, MAX_PICTURE_BYTES, MEDIA_TYPE};

pub(super) fn visible_picture(picture: Picture) -> io::Result<Picture> {
    if picture.is_black() {
        return Err(io::Error::other("the screen is locked or unavailable"));
    }
    Ok(picture)
}

impl LocalScreen {
    /// Serves bounded pictures on the private pipes of `computer capture-screen`.
    pub fn capture_requested_pictures(&self) -> io::Result<()> {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        while input.read(&mut [0])? != 0 {
            let picture = self.watch_picture()?;
            output.write_all(&picture.width.to_be_bytes())?;
            output.write_all(&picture.height.to_be_bytes())?;
            output.write_all(&(picture.bytes.len() as u32).to_be_bytes())?;
            output.write_all(&picture.bytes)?;
            output.flush()?;
        }
        Ok(())
    }
}

/// One Local viewer's byte stream and the task that owns its capture process.
pub struct LocalWatch {
    stream: DuplexStream,
    server: Option<tokio::task::JoinHandle<io::Result<u64>>>,
}

impl LocalWatch {
    pub(super) fn open(display: Option<&str>) -> io::Result<Self> {
        let (stream, peer) = tokio::io::duplex(64 * 1024);
        let mut command = Command::new(std::env::current_exe()?);
        if let Some(display) = display {
            command.env("DISPLAY", display);
        } else {
            command.env_remove("DISPLAY");
        }
        let mut child = command
            .args(["computer", "capture-screen"])
            .env("TOKIO_WORKER_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let server = tokio::spawn(async move {
            // Drain diagnostics while serving so a noisy native backend cannot
            // fill stderr and stall its frame pipe. Keep only the final error.
            let serve = async {
                let result = rfb::serve(peer, Capture { input, output }).await;
                let _ = child.kill().await;
                result
            };
            let (result, diagnostic) = tokio::join!(serve, capture_diagnostic(stderr));
            result.map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Local screen unavailable: {}",
                        diagnostic.as_deref().unwrap_or(&error.to_string())
                    ),
                )
            })
        });
        Ok(Self {
            stream,
            server: Some(server),
        })
    }

    // The peer pipe closes as soon as RFB stops, just before the capture task
    // finishes. Deliver its result to the channel instead of hiding it as EOF.
    fn poll_result(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(task) = &mut self.server {
            let result = std::task::ready!(Pin::new(task).poll(cx));
            self.server = None;
            result??;
        }
        Poll::Ready(Ok(()))
    }
}

async fn capture_diagnostic(mut stderr: impl AsyncRead + Unpin) -> Option<String> {
    let mut last = std::collections::VecDeque::with_capacity(512);
    let mut buf = [0; 512];
    while let Ok(n) = stderr.read(&mut buf).await {
        if n == 0 {
            break;
        }
        last.drain(..(last.len() + n).saturating_sub(buf.len()));
        last.extend(&buf[..n]);
    }
    String::from_utf8_lossy(last.make_contiguous())
        .lines()
        .last()
        .map(|s| s.trim_start_matches("Error: ").to_owned())
}
struct Capture<W, R> {
    input: W,
    output: R,
}
impl<W: AsyncWrite + Unpin + Send, R: AsyncRead + Unpin + Send> rfb::Pictures for Capture<W, R> {
    async fn next(&mut self) -> io::Result<Picture> {
        tokio::time::timeout(Duration::from_secs(5), async {
            self.input.write_u8(1).await?;
            let width = self.output.read_u32().await?;
            let height = self.output.read_u32().await?;
            let size = self.output.read_u32().await? as usize;
            if !(1..=MAX_EDGE).contains(&width)
                || !(1..=MAX_EDGE).contains(&height)
                || !(1..=MAX_PICTURE_BYTES).contains(&size)
            {
                return Err(io::Error::other("invalid screen picture"));
            }
            let mut bytes = vec![0; size];
            self.output.read_exact(&mut bytes).await?;
            Ok(Picture {
                media_type: MEDIA_TYPE,
                width,
                height,
                display_width: width,
                display_height: height,
                bytes,
            })
        })
        .await?
    }
}
impl Drop for LocalWatch {
    fn drop(&mut self) {
        if let Some(task) = &self.server {
            task.abort();
        }
    }
}

impl AsyncRead for LocalWatch {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let filled = buf.filled().len();
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        std::task::ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        if buf.filled().len() == filled {
            self.poll_result(cx)
        } else {
            Poll::Ready(Ok(()))
        }
    }
}
impl AsyncWrite for LocalWatch {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match std::task::ready!(Pin::new(&mut self.stream).poll_write(cx, buf)) {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(error) => {
                std::task::ready!(self.poll_result(cx))?;
                Poll::Ready(Err(error))
            }
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::rfb::Pictures;
    use super::*;

    #[tokio::test]
    async fn closing_the_frame_pipe_delivers_the_capture_failure() {
        let (stream, peer) = tokio::io::duplex(16);
        let task = tokio::spawn(async move {
            drop(peer);
            Err(io::Error::other("screen_recording: denied"))
        });
        let mut watch = LocalWatch {
            stream,
            server: Some(task),
        };
        assert_eq!(
            watch.read_u8().await.unwrap_err().to_string(),
            "screen_recording: denied"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_capture_expires_even_after_a_partial_header() {
        let (mut child, output) = tokio::io::duplex(16);
        child.write_u32(64).await.unwrap();
        let mut capture = Capture {
            input: tokio::io::sink(),
            output,
        };
        assert_eq!(
            capture.next().await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn black_pixels_fail_closed_before_a_picture_can_be_sent() {
        let frame = |value| crate::picture::encode_picture(&[value; 3], 1, 1).unwrap();
        assert!(visible_picture(frame(0)).is_err());
        assert!(visible_picture(frame(127)).is_ok());
    }
}
