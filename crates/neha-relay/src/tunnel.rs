//! Yamux configuration and the stream header reader shared by both ends.

use std::net::SocketAddr;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt as _};

use crate::protocol::{StreamHeaderError, decode_stream_header, encode_stream_header};

/// The Yamux window each stream starts with (and keeps as its floor).
pub const STREAM_WINDOW_BYTES: usize = 256 * 1024;

/// The upper bound on streams a tunnel can configure.
pub const MAX_STREAMS_CEILING: usize = 1024;

/// The largest WebSocket message and frame either end accepts.
pub const MAX_WS_MESSAGE_BYTES: usize = 1024 * 1024;

/// The extra Yamux stream slots reserved for streams that are closing.
///
/// A response body can release its stream permit before Yamux has finished
/// removing the closed stream; the headroom keeps that hand-over from making
/// `poll_new_outbound` return the fatal `TooManyStreams` error.
const STREAM_HEADROOM: usize = 16;

/// The laptop side's view of one relay stream, implementing Tokio I/O.
pub type TunnelStream = Compat<yamux::Stream>;

/// A stream header could not be read.
#[derive(Debug, Error)]
pub enum StreamReadError {
    /// The bytes on the stream did not form a valid header.
    #[error("the stream header is invalid: {0}")]
    Header(#[from] StreamHeaderError),
    /// The stream failed while reading.
    #[error("the stream failed while reading its header: {0}")]
    Io(#[from] std::io::Error),
}

/// Returns the Yamux configuration for one tunnel.
///
/// Each stream keeps the Yamux 256 KiB receive window, and the connection's
/// total window is capped at one window per stream slot, so one tunnel's
/// buffered bytes stay bounded by its stream limit plus the closing-stream
/// headroom.
#[must_use]
pub fn yamux_config(max_streams: usize) -> yamux::Config {
    let yamux_streams = yamux_stream_budget(max_streams);
    let mut config = yamux::Config::default();
    config.set_max_num_streams(yamux_streams);
    config.set_max_connection_receive_window(Some(yamux_streams * STREAM_WINDOW_BYTES));
    config
}

/// Returns the total Yamux stream slots for a tunnel stream cap.
fn yamux_stream_budget(max_streams: usize) -> usize {
    max_streams
        .clamp(1, MAX_STREAMS_CEILING)
        .saturating_add(STREAM_HEADROOM)
}

/// Adapts one Yamux stream to Tokio's I/O traits.
#[must_use]
pub fn tunnel_stream(stream: yamux::Stream) -> TunnelStream {
    stream.compat()
}

/// Reads the minimal per-stream header before any proxied bytes.
pub async fn read_stream_header<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<SocketAddr>, StreamReadError> {
    let mut prefix = [0_u8; 2];
    reader.read_exact(&mut prefix).await?;
    let total = match crate::protocol::stream_header_len(&prefix) {
        Ok(total) => total,
        Err(error) => return Err(error.into()),
    };
    let mut header = vec![0_u8; total];
    header[..2].copy_from_slice(&prefix);
    reader.read_exact(&mut header[2..]).await?;
    let (peer, _) = decode_stream_header(&header)?;
    Ok(peer)
}

/// Writes the minimal per-stream header.
pub async fn write_stream_header<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    peer: Option<SocketAddr>,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    writer.write_all(&encode_stream_header(peer)).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yamux_stream_budget_keeps_closing_headroom_at_the_ceiling() {
        assert_eq!(yamux_stream_budget(0), 1 + STREAM_HEADROOM);
        assert_eq!(yamux_stream_budget(64), 64 + STREAM_HEADROOM);
        assert_eq!(
            yamux_stream_budget(MAX_STREAMS_CEILING),
            MAX_STREAMS_CEILING + STREAM_HEADROOM
        );
    }
}
