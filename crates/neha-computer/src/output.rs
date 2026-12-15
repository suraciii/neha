//! Bounded tool output.
//!
//! A Computer keeps a bounded head and tail of what it reads, so one command
//! or one file cannot put an unbounded amount of text into a Model's context.
//! The rendering rules live in [`neha::computer`] because the in-process
//! runtime and a runtime that reaches another machine over a connection render
//! the same bytes; this module keeps the async pipe reader and binds the
//! picture codec for the in-process runtime's file reads.

use tokio::io::{AsyncRead, AsyncReadExt as _};

pub use neha::computer::{
    FileContent, HEAD_BYTES, MAX_READ_BYTES, PictureFormat, ShellExit, ShellOutcome, ShellStream,
    TAIL_BYTES, render_shell, shell_result, truncate,
};

/// Reads one shell stream into a bounded [`ShellStream`].
///
/// # Errors
///
/// Returns the reader's error.
pub async fn read_shell_stream(mut reader: impl AsyncRead + Unpin) -> std::io::Result<ShellStream> {
    let mut stream = ShellStream::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        stream.push(&buffer[..read]);
    }

    Ok(stream)
}

/// Renders the bytes one file read returned.
///
/// `bytes` is the whole file when it fit [`MAX_READ_BYTES`], or its beginning
/// otherwise; `tail` carries the end of a file that did not fit. `shown` names
/// the file in a summary or a refusal, and `length` is its full size. A
/// recognized image is decoded through this Computer's picture pipeline.
///
/// # Errors
///
/// Returns the refusal for an image larger than the read limit or one this
/// build cannot decode.
pub fn render_file(
    bytes: &[u8],
    tail: Option<&[u8]>,
    length: u64,
    shown: &str,
) -> Result<FileContent, String> {
    neha::computer::render_file(bytes, tail, length, shown, crate::picture::encode_image)
}
