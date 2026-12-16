//! Timeouts on the public relay connection.
//!
//! The wrapper enforces both public-side guards the relay promises: a write
//! that cannot make progress for 10 seconds fails (a slow or stalled phone),
//! and a connection with no activity in either direction for 300 seconds
//! closes (an idle keep-alive connection or a wedged peer). The timer resets
//! on reads and writes alike, so a long download that only sends data to the
//! phone still counts as active.

use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

use super::{IDLE_TIMEOUT, SLOW_WRITE_TIMEOUT};

pub(super) struct TimedIo<T> {
    inner: T,
    read_idle_timeout: Duration,
    slow_write_timeout: Duration,
    read_idle: Pin<Box<Sleep>>,
    write_deadline: Pin<Box<Sleep>>,
    write_waiting: bool,
}

impl<T> TimedIo<T> {
    pub(super) fn new(inner: T) -> Self {
        Self::with_timeouts(inner, IDLE_TIMEOUT, SLOW_WRITE_TIMEOUT)
    }

    fn with_timeouts(inner: T, idle: Duration, slow_write: Duration) -> Self {
        let now = Instant::now();
        Self {
            inner,
            read_idle_timeout: idle,
            slow_write_timeout: slow_write,
            read_idle: Box::pin(tokio::time::sleep_until(now + idle)),
            write_deadline: Box::pin(tokio::time::sleep_until(now + slow_write)),
            write_waiting: false,
        }
    }

    fn touch(&mut self) {
        self.read_idle
            .as_mut()
            .reset(Instant::now() + self.read_idle_timeout);
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for TimedIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    this.touch();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => match this.read_idle.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the public connection was idle",
                ))),
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for TimedIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if !this.write_waiting {
            this.write_waiting = true;
            this.write_deadline
                .as_mut()
                .reset(Instant::now() + this.slow_write_timeout);
        }
        match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(result) => {
                this.write_waiting = false;
                if let Ok(written) = result
                    && written > 0
                {
                    this.touch();
                }
                Poll::Ready(result)
            }
            Poll::Pending => match this.write_deadline.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the public connection did not accept a write in time",
                ))),
                Poll::Pending => Poll::Pending,
            },
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                this.touch();
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test(start_paused = true)]
    async fn a_slow_write_to_a_stalled_peer_times_out() {
        let (client, _unread_peer) = tokio::io::duplex(1);
        let mut io =
            TimedIo::with_timeouts(client, Duration::from_secs(300), Duration::from_secs(10));
        io.write_all(b"a").await.expect("the buffer takes one byte");
        let write = tokio::spawn(async move { io.write_all(b"b").await });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(11)).await;
        let error = write
            .await
            .expect("the write task joins")
            .expect_err("the stalled write times out");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_read_times_out() {
        let (_silent_peer, server) = tokio::io::duplex(8);
        let mut io =
            TimedIo::with_timeouts(server, Duration::from_secs(300), Duration::from_secs(10));
        let read = tokio::spawn(async move {
            let mut buffer = [0_u8; 4];
            io.read(&mut buffer).await.map(|_| ())
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(301)).await;
        let error = read
            .await
            .expect("the read task joins")
            .expect_err("the idle read times out");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
