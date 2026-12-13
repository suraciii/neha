//! Bounded tool output.
//!
//! A Computer keeps a bounded head and tail of what it reads, so one command
//! or one file cannot put an unbounded amount of text into a Model's context.
//! The rules live here because the in-process runtime and a runtime that
//! reaches another machine over a connection render the same bytes.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _};

use crate::Picture;
use crate::action::{ActionResult, ActionStatus, ShellOutput, ToolOutput};

/// How many bytes of the beginning an output keeps.
pub const HEAD_BYTES: usize = 8 * 1024;
/// How many bytes of the end an output keeps.
pub const TAIL_BYTES: usize = 24 * 1024;
/// The largest file one read returns whole; a larger file keeps a head and tail.
pub const MAX_READ_BYTES: usize = 8 * 1024 * 1024;
/// How many complete stdout bytes a shell result carries to the Space.
pub(crate) const MAX_SHELL_STDOUT_BYTES: usize = 1024 * 1024;

/// Keeps a bounded head and tail, naming the bytes in between.
#[must_use]
pub fn truncate(text: String) -> ToolOutput {
    let bytes = text.as_bytes();
    if bytes.len() <= HEAD_BYTES + TAIL_BYTES {
        return ToolOutput::full(text);
    }
    let head_end = floor_boundary(&text, HEAD_BYTES);
    let tail_start = ceil_boundary(&text, bytes.len() - TAIL_BYTES);
    let omitted = tail_start - head_end;
    let mut output = String::with_capacity(HEAD_BYTES + TAIL_BYTES + 64);
    output.push_str(&text[..head_end]);
    output.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
    output.push_str(&text[tail_start..]);

    ToolOutput {
        text: output,
        truncated: true,
        omitted_bytes: omitted as u64,
        shell: None,
    }
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// One shell stream's bounded head and tail.
///
/// Bytes are pushed as the stream delivers them, so a runtime that reads a
/// pipe and one that reads a connection collect the same value.
#[derive(Default)]
pub struct ShellStream {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
    /// The complete stream, while it still fits the Space's redaction budget.
    raw: Vec<u8>,
    raw_complete: bool,
}

impl ShellStream {
    /// Starts an empty stream.
    #[must_use]
    pub fn new() -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
            raw: Vec::new(),
            raw_complete: true,
        }
    }

    /// Builds a stream from bounded parts whose middle is already omitted.
    pub(crate) fn from_parts(head: Vec<u8>, tail: Vec<u8>, total: u64) -> Self {
        Self {
            head,
            tail: tail.into(),
            total,
            raw: Vec::new(),
            raw_complete: false,
        }
    }

    fn head(&self) -> &[u8] {
        &self.head
    }

    fn tail(&self) -> Vec<u8> {
        self.tail.iter().copied().collect()
    }

    /// Adds the bytes one read delivered.
    pub fn push(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        if self.raw_complete {
            if self.raw.len().saturating_add(bytes.len()) > MAX_SHELL_STDOUT_BYTES {
                self.raw_complete = false;
                self.raw.clear();
            } else {
                self.raw.extend_from_slice(bytes);
            }
        }
        let mut rest = bytes;
        if self.head.len() < HEAD_BYTES {
            let room = HEAD_BYTES - self.head.len();
            let take = rest.len().min(room);
            self.head.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        for byte in rest {
            if self.tail.len() == TAIL_BYTES {
                self.tail.pop_front();
            }
            self.tail.push_back(*byte);
        }
    }

    /// How many bytes the stream held.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.total
    }

    fn full(&self) -> Vec<u8> {
        let mut bytes = self.head.clone();
        bytes.extend(self.tail.iter().copied());
        bytes
    }

    fn raw(&self) -> &[u8] {
        &self.raw
    }

    fn prefix(&self, length: usize) -> Vec<u8> {
        let length = length.min(self.total as usize).min(self.head.len());
        self.head[..length].to_vec()
    }

    fn suffix(&self, length: usize) -> Vec<u8> {
        // The tail is the only retained part a suffix may come from. Reaching
        // into the head would repeat bytes the head block already answered,
        // and a scrubbed tail can be shorter than the requested budget.
        let length = length.min(self.tail.len());
        self.tail
            .iter()
            .skip(self.tail.len() - length)
            .copied()
            .collect()
    }
}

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

/// How a shell command ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShellExit {
    /// The command exited with this code.
    Code(i32),
    /// This machine killed the command with a numbered Unix signal.
    Signal {
        /// The signal number.
        number: i32,
        /// The signal's common name.
        name: &'static str,
    },
    /// The remote side killed the command and named only the signal.
    NamedSignal(String),
    /// The command ended and reported no status.
    #[default]
    Missing,
}

impl ShellExit {
    /// Reads the exit of a finished local process.
    #[must_use]
    pub fn from_status(status: &std::process::ExitStatus) -> Self {
        if let Some(code) = status.code() {
            return Self::Code(code);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;

            if let Some(signal) = status.signal() {
                return Self::Signal {
                    number: signal,
                    name: signal_name(signal),
                };
            }
        }
        Self::Missing
    }

    /// The exit code when the command exited normally.
    #[must_use]
    pub fn code(&self) -> Option<i32> {
        match self {
            Self::Code(code) => Some(*code),
            Self::Signal { .. } | Self::NamedSignal(_) | Self::Missing => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Code(code) => code.to_string(),
            Self::Signal { number, name } => {
                format!("none (killed by signal {number} / {name})")
            }
            Self::NamedSignal(name) => format!("none (killed by signal {name})"),
            Self::Missing => "none".to_owned(),
        }
    }
}

/// What one shell execution reported about its exit and its streams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellOutcome {
    /// The command's exit.
    pub exit: ShellExit,
    /// Whether the command ran past its time limit.
    pub timed_out: bool,
    /// Whether stdout could not be drained.
    pub stdout_lost: bool,
    /// Whether either stream could not be drained.
    pub drain_lost: bool,
}

/// Renders the bounded output of one shell execution.
///
/// The text is the same for every runtime: a timed-out sentence, the exit, a
/// drain note, and the stdout and stderr blocks under one shared budget.
#[must_use]
pub fn render_shell(
    stdout: &ShellStream,
    stderr: &ShellStream,
    outcome: &ShellOutcome,
    timeout: Duration,
) -> ToolOutput {
    let exit = &outcome.exit;
    let timed_out = outcome.timed_out;
    let stdout_lost = outcome.stdout_lost;
    let drain_lost = outcome.drain_lost;
    let exit_code = exit.code();
    let shell =
        (!timed_out && !stdout_lost && stdout.raw_complete && exit_code.is_some()).then(|| {
            Box::new(ShellOutput {
                exit_code,
                // The Space redacts the complete stdout and computes this digest;
                // the Computer never records or hashes plaintext itself.
                stdout_sha256: String::new(),
                stdout: String::from_utf8_lossy(stdout.raw()).into_owned(),
                stdout_truncated: stdout.total > (HEAD_BYTES + TAIL_BYTES) as u64,
                stdout_complete: stdout.raw_complete,
            })
        });
    let total = stdout.total.saturating_add(stderr.total);
    let mut text = String::new();
    if timed_out {
        text.push_str(&format!(
            "the command ran past its {}s time limit and was killed\n",
            seconds(timeout)
        ));
    }
    text.push_str(&format!("exit code: {}\n", exit.text()));
    if drain_lost {
        text.push_str("[the shell's output could not be drained]\n");
    }

    if total <= (HEAD_BYTES + TAIL_BYTES) as u64 {
        if stdout.total > 0 {
            text.push_str("stdout:\n");
            text.push_str(&String::from_utf8_lossy(&stdout.full()));
            text.push('\n');
        }
        if stderr.total > 0 {
            text.push_str("stderr:\n");
            text.push_str(&String::from_utf8_lossy(&stderr.full()));
            text.push('\n');
        }
        return ToolOutput {
            text,
            truncated: false,
            omitted_bytes: 0,
            shell,
        };
    }

    // One shared budget: the first HEAD_BYTES of the output and then its
    // last TAIL_BYTES. The omitted count is the real number of bytes
    // between what is shown.
    let head_stdout = HEAD_BYTES.min(stdout.total as usize);
    let head_stderr = (HEAD_BYTES - head_stdout).min(stderr.total as usize);
    let tail_stderr = TAIL_BYTES.min(stderr.total as usize);
    let tail_stdout = (TAIL_BYTES - tail_stderr).min(stdout.total as usize);
    // A scrubbed stream may retain fewer bytes than the budget asks for; the
    // omission count names what is actually missing from the answer.
    let stdout_head = stdout.prefix(head_stdout);
    let stderr_head = stderr.prefix(head_stderr);
    let stdout_tail = stdout.suffix(tail_stdout);
    let stderr_tail = stderr.suffix(tail_stderr);
    if !stdout_head.is_empty() {
        text.push_str("stdout:\n");
        text.push_str(&String::from_utf8_lossy(&stdout_head));
        text.push('\n');
    }
    if !stderr_head.is_empty() {
        text.push_str("stderr:\n");
        text.push_str(&String::from_utf8_lossy(&stderr_head));
        text.push('\n');
    }
    let shown =
        (stdout_head.len() + stderr_head.len() + stdout_tail.len() + stderr_tail.len()) as u64;
    let omitted = total.saturating_sub(shown);
    text.push_str(&format!("[... {omitted} bytes omitted ...]\n"));
    if !stdout_tail.is_empty() {
        text.push_str("stdout tail:\n");
        text.push_str(&String::from_utf8_lossy(&stdout_tail));
        text.push('\n');
    }
    if !stderr_tail.is_empty() {
        text.push_str("stderr tail:\n");
        text.push_str(&String::from_utf8_lossy(&stderr_tail));
        text.push('\n');
    }

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
        shell,
    }
}

/// Renders a shell result whose credentials are removed before truncation.
///
/// Truncation keeps the first [`HEAD_BYTES`] and last [`TAIL_BYTES`] of a
/// stream. Scrubbing afterwards would see a token cut by that boundary as two
/// harmless fragments, so a complete stream is scrubbed whole first and then
/// truncated. A stream too large to keep whole is scrubbed window by window,
/// and a window edge that could cut a credential is withheld rather than
/// answered in part.
#[must_use]
pub(crate) fn render_shell_redacted(
    stdout: &ShellStream,
    stderr: &ShellStream,
    outcome: &ShellOutcome,
    timeout: Duration,
    redactor: &crate::local::cli_bridge::Redactor,
) -> ToolOutput {
    if redactor.is_empty() {
        return render_shell(stdout, stderr, outcome, timeout);
    }
    let stdout = scrub_stream(stdout, redactor);
    let stderr = scrub_stream(stderr, redactor);
    render_shell(&stdout, &stderr, outcome, timeout)
}

/// Removes credentials from one stream before its head and tail are chosen.
fn scrub_stream(
    stream: &ShellStream,
    redactor: &crate::local::cli_bridge::Redactor,
) -> ShellStream {
    if stream.raw_complete {
        let text = String::from_utf8_lossy(stream.raw()).into_owned();
        let scrubbed = redactor.scrub(&text);
        let mut scrubbed_stream = ShellStream::new();
        scrubbed_stream.push(scrubbed.as_bytes());
        return scrubbed_stream;
    }
    // A stream too large to keep whole has only its head and tail. Withhold a
    // head suffix that could be a credential's first bytes and a tail prefix
    // that could be its last bytes, so no window ever answers a fragment.
    let head = String::from_utf8_lossy(stream.head()).into_owned();
    let (head, _covered) = redactor.scrub_prefix(&head, false);
    let tail = String::from_utf8_lossy(&stream.tail()).into_owned();
    let leading = redactor.leading_partial_len(&tail);
    let leading = redactor.trim_point(&tail, leading);
    let (tail, _covered) = redactor.scrub_prefix(&tail[leading..], true);
    ShellStream::from_parts(head.into_bytes(), tail.into_bytes(), stream.total)
}

/// Builds the action result of a shell that reported its exit.
///
/// A timeout is [`ActionStatus::TimedOut`]; an exit code of zero is
/// [`ActionStatus::Succeeded`]; anything else is a failure with the same
/// wording the in-process runtime has always used.
#[must_use]
pub fn shell_result(output: ToolOutput, outcome: &ShellOutcome) -> ActionResult {
    if outcome.timed_out {
        return ActionResult {
            status: ActionStatus::TimedOut,
            output,
            error: Some("timed out".to_owned()),
        };
    }
    if outcome.exit.code() == Some(0) {
        return ActionResult::succeeded(output);
    }
    let reason = outcome.exit.code().map_or_else(
        || "the command was terminated by a signal".to_owned(),
        |code| format!("the command exited with code {code}"),
    );

    ActionResult {
        status: ActionStatus::Failed,
        output,
        error: Some(reason),
    }
}

/// What one file read returned.
pub enum FileContent {
    /// A raster image the model reads as a picture.
    Picture {
        /// The decoded picture.
        picture: Picture,
        /// The one-line summary the model reads instead of pixels.
        text: String,
    },
    /// Text rendered with its truncation details.
    Text(ToolOutput),
}

/// Renders the bytes one file read returned.
///
/// `bytes` is the whole file when it fit [`MAX_READ_BYTES`], or its beginning
/// otherwise; `tail` carries the end of a file that did not fit. `shown` names
/// the file in a summary or a refusal, and `length` is its full size.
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
    if let Some((name, format)) = image_format(bytes) {
        if length > MAX_READ_BYTES as u64 {
            return Err(format!(
                "the image is larger than the {MAX_READ_BYTES}-byte read limit: {shown}"
            ));
        }
        return match crate::picture::encode_image(bytes, format) {
            Ok(picture) => {
                let text = format!(
                    "image: {shown} ({name}, {}x{}, {length} bytes)",
                    picture.display_width, picture.display_height
                );
                Ok(FileContent::Picture { picture, text })
            }
            Err(error) => Err(format!("cannot read image {shown}: {error}")),
        };
    }
    let output = match tail {
        Some(tail) => join_head_and_tail(bytes, tail, length),
        None => truncate(String::from_utf8_lossy(bytes).into_owned()),
    };

    Ok(FileContent::Text(output))
}

/// Recognizes the raster formats a file read may turn into a picture.
fn image_format(bytes: &[u8]) -> Option<(&'static str, image::ImageFormat)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("PNG", image::ImageFormat::Png))
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("JPEG", image::ImageFormat::Jpeg))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("WebP", image::ImageFormat::WebP))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("GIF", image::ImageFormat::Gif))
    } else {
        None
    }
}

fn join_head_and_tail(head: &[u8], tail: &[u8], length: u64) -> ToolOutput {
    let omitted = length
        .saturating_sub(head.len() as u64)
        .saturating_sub(tail.len() as u64);
    let mut text = String::from_utf8_lossy(head).into_owned();
    text.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
    text.push_str(&String::from_utf8_lossy(tail));

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
        shell: None,
    }
}

/// Formats a duration as seconds without inventing precision it does not have.
fn seconds(duration: Duration) -> String {
    if duration.subsec_nanos() == 0 {
        return duration.as_secs().to_string();
    }
    format!("{:.3}", duration.as_secs_f64())
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

/// Returns the common name for a Unix signal number.
#[cfg(unix)]
fn signal_name(signal: i32) -> &'static str {
    match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGCHLD => "SIGCHLD",
        libc::SIGCONT => "SIGCONT",
        libc::SIGSTOP => "SIGSTOP",
        libc::SIGTSTP => "SIGTSTP",
        libc::SIGTTIN => "SIGTTIN",
        libc::SIGTTOU => "SIGTTOU",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HEAD_BYTES, MAX_SHELL_STDOUT_BYTES, ShellExit, ShellOutcome, ShellStream, TAIL_BYTES,
        render_shell, render_shell_redacted, truncate,
    };
    use crate::local::cli_bridge::Redactor;
    use std::time::Duration;

    fn finished() -> ShellOutcome {
        ShellOutcome {
            exit: ShellExit::Code(0),
            ..ShellOutcome::default()
        }
    }

    /// A token that begins just before the 8 KiB head would be cut in two by
    /// truncation. The whole stream is scrubbed first, so no prefix survives.
    #[test]
    fn a_token_crossing_the_head_boundary_is_scrubbed_before_truncation() {
        let redactor = Redactor::new(vec!["token-0123456789".to_owned()]);
        let mut stdout = ShellStream::new();
        stdout.push(&vec![b'A'; HEAD_BYTES - 20]);
        stdout.push(b"token-0123456789");
        stdout.push(&vec![b'B'; TAIL_BYTES + 100]);
        let output = render_shell_redacted(
            &stdout,
            &ShellStream::new(),
            &finished(),
            Duration::from_secs(30),
            &redactor,
        );
        assert!(
            !output.text.contains("token"),
            "a token prefix leaked: {}",
            output.text
        );
        assert!(!output.text.contains("token-0123"), "{}", output.text);
        assert!(output.text.contains("[redacted]"), "{}", output.text);
        let shell = output.shell.expect("a normal exit keeps the shell output");
        assert!(!shell.stdout.contains("token-0123"), "{}", shell.stdout);
    }

    /// A scrubbed stream keeps its original total but only a bounded head and
    /// tail. A requested suffix larger than the retained head and tail must
    /// clamp instead of underflowing, and the omission count must name the
    /// bytes the answer actually omits.
    #[test]
    fn a_shrunken_stream_suffix_clamps_to_its_retained_parts() {
        let stdout = ShellStream::from_parts(vec![b'a'; 10], vec![b'b'; 5], 100_000);
        let output = render_shell(
            &stdout,
            &ShellStream::new(),
            &finished(),
            Duration::from_secs(30),
        );
        assert!(output.truncated);
        assert_eq!(output.omitted_bytes, 100_000 - 15);
        assert!(
            output.text.contains("99985 bytes omitted"),
            "{}",
            output.text
        );
    }

    /// A token that starts in the omitted middle and ends inside the tail
    /// window is withheld whole, even when full matches in the head also
    /// shrink the retained stream.
    #[test]
    fn a_token_crossing_the_tail_window_is_withheld_after_head_scrubbing() {
        let token = "tail-token-0123456789";
        let redactor = Redactor::new(vec![token.to_owned()]);
        let total = MAX_SHELL_STDOUT_BYTES + TAIL_BYTES + 100;
        let token_start = total - TAIL_BYTES - 5;
        let mut stdout = ShellStream::new();
        stdout.push(&[b'A'; 100]);
        for _ in 0..20 {
            stdout.push(token.as_bytes());
        }
        stdout.push(&vec![b'A'; token_start - 100 - token.len() * 20]);
        stdout.push(token.as_bytes());
        stdout.push(&vec![b'B'; total - token_start - token.len()]);
        let output = render_shell_redacted(
            &stdout,
            &ShellStream::new(),
            &finished(),
            Duration::from_secs(30),
            &redactor,
        );
        assert!(!output.text.contains("tail-token"), "{}", output.text);
        assert!(!output.text.contains("ail-token"), "{}", output.text);
        assert!(!output.text.contains("0123456789"), "{}", output.text);
    }

    /// A stream too large to keep whole is scrubbed window by window, and a
    /// window boundary that could cut a token withholds the partial bytes.
    #[test]
    fn a_token_at_a_lost_boundary_is_withheld_not_answered_in_part() {
        let redactor = Redactor::new(vec!["token-0123456789".to_owned()]);
        let mut stdout = ShellStream::new();
        stdout.push(&vec![b'A'; HEAD_BYTES - 4]);
        stdout.push(b"token-0123456789");
        stdout.push(&vec![b'B'; MAX_SHELL_STDOUT_BYTES + TAIL_BYTES]);
        let output = render_shell_redacted(
            &stdout,
            &ShellStream::new(),
            &finished(),
            Duration::from_secs(30),
            &redactor,
        );
        assert!(output.truncated);
        assert!(!output.text.contains("token-0123"), "{}", output.text);
        assert!(!output.text.contains("oken-0123456789"), "{}", output.text);
    }

    #[test]
    fn a_short_output_is_whole() {
        let output = truncate("hello".to_owned());

        assert_eq!(output.text, "hello");
        assert!(!output.truncated);
    }

    #[test]
    fn a_long_output_keeps_the_head_and_tail() {
        let text = format!("{}{}", "a".repeat(HEAD_BYTES), "z".repeat(TAIL_BYTES + 100));
        let output = truncate(text);

        assert!(output.truncated);
        assert!(output.text.starts_with("aaa"));
        assert!(output.text.ends_with("zzz"));
        assert_eq!(output.omitted_bytes, 100);
    }

    #[test]
    fn the_complete_stdout_stream_is_kept_for_space_redaction() {
        let mut first = ShellStream::new();
        let mut second = ShellStream::new();
        let left = vec![b'a'; HEAD_BYTES + TAIL_BYTES + 10];
        let mut right = left.clone();
        right[HEAD_BYTES + 2] = b'b';
        first.total = left.len() as u64;
        second.total = right.len() as u64;
        first.head.extend_from_slice(&left[..HEAD_BYTES]);
        second.head.extend_from_slice(&right[..HEAD_BYTES]);
        first.raw = left;
        second.raw = right;
        assert_eq!(first.full(), second.full());
        assert_ne!(first.raw(), second.raw());
        assert!(first.raw_complete && second.raw_complete);
    }
}
