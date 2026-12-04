//! The X11 request/reply path is synchronous and may stall waiting for the X server.
//! A disposable Neha process owns that connection. Its only input is a request
//! for another screenshot. Dropping the viewer kills a pending capture too.
use std::io;
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::process::Command;

#[cfg(target_os = "linux")]
use super::LocalScreen;
use super::rfb;
use crate::Picture;
use crate::picture::{MAX_EDGE, MAX_PICTURE_BYTES, MEDIA_TYPE};

#[cfg(target_os = "linux")]
impl LocalScreen {
    /// Serves bounded pictures on the private pipes of `computer capture-screen`.
    pub fn capture_requested_pictures(&self) -> io::Result<()> {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        while input.read(&mut [0])? != 0 {
            let picture = self
                .driver()
                .map_err(io::Error::other)?
                .picture()
                .map_err(io::Error::other)?;
            if picture.is_black() {
                return Err(io::Error::other("the screen is unavailable"));
            }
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
    server: tokio::task::JoinHandle<io::Result<u64>>,
}

impl LocalWatch {
    pub(super) fn open(display: &str) -> io::Result<Self> {
        let (stream, peer) = tokio::io::duplex(64 * 1024);
        let mut child = Command::new(std::env::current_exe()?)
            .args(["computer", "capture-screen"])
            .env("DISPLAY", display)
            .env("TOKIO_WORKER_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let server = tokio::spawn(async move {
            let result = rfb::serve(peer, Capture { input, output }).await;
            let _ = child.kill().await;
            result
        });
        Ok(Self { stream, server })
    }
}
struct Capture {
    input: tokio::process::ChildStdin,
    output: tokio::process::ChildStdout,
}
impl rfb::Pictures for Capture {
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
        self.server.abort();
    }
}
impl AsyncRead for LocalWatch {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}
impl AsyncWrite for LocalWatch {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
