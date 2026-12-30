//! Managed process and terminal sessions on one Computer.
//!
//! A session outlives the frame that started it: it keeps running while the
//! Space reads its output by cursor, writes its input, or does something else
//! on the same machine. The manager owns every session the channel started, so
//! the end of the channel ends them (Law 7), and each session's output lives in
//! a bounded ring a read can resume from at any time.
//!
//! Process frames do not go through the serial action queue: a wait of up to
//! five minutes for output or exit must not hold a `shell` or a file read behind it.
//! The daemon channel spawns one task per process frame beside its reader,
//! exactly as it does for a screen.

use std::collections::VecDeque;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::channel::SyncedProcessSession;

use super::LocalRuntime;
use super::output_spill::{OutputSpill, SpillTarget, spill_guard};
#[cfg(target_os = "linux")]
use super::process::IdentityProbe;
use super::process::{BoxedRead, Identity};

#[cfg(target_os = "macos")]
pub(super) use neha_sandbox::darwin_process;

mod types;
pub use types::*;
/// Which of a session's two streams one piece of state describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stream {
    Stdout,
    Stderr,
}

/// One stream's retained output.
#[derive(Default)]
struct Ring {
    bytes: VecDeque<u8>,
    /// How many bytes this stream produced in total.
    total: u64,
    /// Optional lazy spill writer opened when bytes are first evicted past
    /// [`STREAM_BUFFER_BYTES`].
    spill: Option<OutputSpill>,
}

impl Ring {
    fn with_spill(spill: Option<OutputSpill>) -> Self {
        Self {
            bytes: VecDeque::new(),
            total: 0,
            spill,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let retained_start = self.retained_start();
        if let Some(spill) = self.spill.as_mut() {
            if spill.is_active() {
                spill.push(bytes);
            } else if !spill.is_disabled()
                && retained_start == 0
                && self.bytes.len().saturating_add(bytes.len()) > STREAM_BUFFER_BYTES
            {
                let prior: Vec<u8> = self.bytes.iter().copied().collect();
                spill.spill_initial_and_chunk(&prior, bytes);
            }
        }
        self.total += bytes.len() as u64;
        self.bytes.extend(bytes.iter().copied());
        while self.bytes.len() > STREAM_BUFFER_BYTES {
            self.bytes.pop_front();
        }
    }

    fn finish_spill(&mut self) {
        if let Some(spill) = self.spill.as_mut() {
            spill.finish();
        }
    }

    fn spill_path(&self) -> Option<&str> {
        self.spill.as_ref().and_then(OutputSpill::shown_path)
    }

    /// The first byte this ring still holds.
    fn retained_start(&self) -> u64 {
        self.total - self.bytes.len() as u64
    }

    /// Copies every byte this ring still holds, oldest first.
    ///
    /// A conversation read parses the whole retained stream, not a page; the
    /// caller takes the copy under the state lock and releases it before the
    /// parse runs.
    fn retained(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
    }

    /// Returns the bytes from `cursor`, at most `budget`, plus the position
    /// they start at and the bytes lost before them.
    ///
    /// A cursor past the stream's end cannot name a byte this session produced,
    /// so it is refused instead of underflowing the retained slice.
    fn read(&self, cursor: u64, budget: usize) -> Result<(u64, Vec<u8>, u64), String> {
        if cursor > self.total {
            return Err(format!(
                "the read cursor {cursor} is beyond this stream's {} bytes",
                self.total
            ));
        }
        let retained_start = self.retained_start();
        let lost = retained_start.saturating_sub(cursor);
        let start = cursor.max(retained_start);
        let skip = (start - retained_start) as usize;
        let take = budget.min(self.bytes.len() - skip);
        Ok((
            start,
            self.bytes.iter().skip(skip).take(take).copied().collect(),
            lost,
        ))
    }

    /// Returns at most the last `budget` bytes this ring holds.
    ///
    /// A snapshot must not re-answer the whole stream: the newest bytes are
    /// what a wake is about.
    fn tail(&self, budget: usize) -> Vec<u8> {
        let skip = self.bytes.len().saturating_sub(budget);
        self.bytes.iter().skip(skip).copied().collect()
    }

    /// Returns at most the last `budget` bytes as one snapshot chunk.
    ///
    /// The cursor names the first byte this answer shows and the lost count is
    /// everything before it: a person watching the tail is told how much older
    /// output the window no longer has, not just what the ring evicted.
    fn tail_chunk(&self, budget: usize, closed: bool) -> Chunk {
        let bytes = self.tail(budget);
        let start = self.total - bytes.len() as u64;
        Chunk {
            cursor: start,
            next_cursor: self.total,
            text: decode_tail_lossy(&bytes),
            lost_bytes: start,
            at_end: closed,
            full_output_path: (start > 0)
                .then(|| self.spill_path().map(str::to_owned))
                .flatten(),
        }
    }
}

/// The byte budget one snapshot gives each stream that has output, out of
/// `total_budget`.
///
/// Both streams must survive a snapshot: a program that printed a line to
/// stdout and failed on stderr would otherwise lose its error entirely. When
/// both wrote, the read budget is shared; when only one did, it gets it all.
fn snapshot_budgets(stdout: &Ring, stderr: &Ring, total_budget: usize) -> (usize, usize) {
    match (stdout.total > 0, stderr.total > 0) {
        (true, true) => (total_budget / 2, total_budget - total_budget / 2),
        (true, false) => (total_budget, 0),
        (false, true) => (0, total_budget),
        (false, false) => (0, 0),
    }
}

/// A test-only pause between recording an exit and publishing its event.
///
/// The pause lives on the manager's `EventHub` and is keyed by session id,
/// so a concurrent session never pauses and a test's hold dies with its own
/// manager.
#[cfg(test)]
mod exit_publish_pause {
    use std::sync::Arc;

    use tokio::sync::Notify;

    use super::session::EventHub;

    pub(super) struct Pause {
        session: String,
        reached: Arc<Notify>,
        release: Arc<Notify>,
    }

    impl EventHub {
        /// Arms one session's exit publish and returns its reached and release
        /// signals. Tests only.
        pub(super) fn pause_exit_publish_for_test(
            &self,
            session: &str,
        ) -> (Arc<Notify>, Arc<Notify>) {
            let reached = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            *self
                .exit_publish_pause
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(Pause {
                session: session.to_owned(),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
            (reached, release)
        }

        /// Holds one armed session between recording its exit and publishing
        /// its event.
        pub(super) async fn pause_before_exit_publish(&self, session: &str) {
            let pause = {
                let mut slot = self
                    .exit_publish_pause
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match slot.as_ref() {
                    Some(pause) if pause.session == session => slot.take(),
                    _ => None,
                }
            };
            if let Some(pause) = pause {
                pause.reached.notify_one();
                pause.release.notified().await;
            }
        }
    }
}

mod session;
use session::*;

/// Reports one leader's exit without reaping it.
///
/// `Ok(true)` means the leader ended and stays a zombie; `Ok(false)` means it
/// is still running; an error means the platform could not answer.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn waitid_nowait(pid: u32) -> std::io::Result<bool> {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: the leader is unreaped and owned by this task, so its pid
        // names it; the buffer is a live local and WNOWAIT leaves the zombie.
        let outcome = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as _,
                &raw mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if outcome == 0 {
            // WNOHANG returns at once whether or not the leader ended, so the
            // report itself decides: an empty one means it is still running.
            // SAFETY: `waitid` filled the structure it was given.
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINTR) {
            return Err(error);
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn pidfd(pid: u32) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: `pidfd_open` returns a new descriptor the caller owns; a negative
    // return is checked before it is wrapped.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::c_long, 0) } as i32;
    (fd >= 0).then(|| unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

/// Polls for one leader's exit, without reaping it and without a blocking
/// thread.
///
/// A kernel without `pidfd_open` has no readiness to wait on, so the exit is
/// polled at the kill retry cadence. The owner still services stop requests
/// between polls, and the group is swept while the leader is a zombie, before
/// the caller reaps it.
#[cfg(target_os = "linux")]
async fn watch_without_pidfd(pid: u32, session: &Arc<Session>) -> std::io::Result<()> {
    let mut retry_at: Option<tokio::time::Instant> = None;
    let mut errors = 0usize;
    loop {
        match waitid_nowait(pid) {
            Ok(true) => return Ok(()),
            // The leader was already reaped, so its id proves nothing about the
            // group: the caller must not sweep it.
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return Err(error),
            Ok(false) => errors = 0,
            Err(_) => {
                // A platform that keeps failing cannot be polled forever: the
                // caller reaps without a sweep rather than looping here.
                errors += 1;
                if errors >= MAX_WATCH_ERRORS {
                    return Err(std::io::Error::other(
                        "the platform could not report the leader's exit",
                    ));
                }
            }
        }
        let retry = async {
            match retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            _ = session.retry_kill.notified() => session.service_requests(),
            _ = retry => {
                session.service_requests();
                retry_at = None;
            }
            _ = tokio::time::sleep(KILL_RETRY) => {}
        }
        if session.has_pending() && retry_at.is_none() {
            retry_at = Some(tokio::time::Instant::now() + KILL_RETRY);
        }
    }
}

/// One interrupt waiting for the task that owns a session's `Child`.
///
/// The deadline is the caller's: a request it has stopped waiting for must not
/// be delivered later, so the owner drops an expired one instead of signalling
/// a session nobody is listening to.
#[cfg(unix)]
struct SignalRequest {
    signal: i32,
    deadline: tokio::time::Instant,
    /// Who decides: `PENDING` until the caller cancels or the owner claims it.
    ///
    /// A caller that stops waiting and an owner that is about to signal race on
    /// this one value; neither can act after the other wins.
    state: Arc<std::sync::atomic::AtomicU8>,
    answer: tokio::sync::oneshot::Sender<Result<(), String>>,
}

/// The request states: waiting, claimed by the owner, or cancelled.
#[cfg(unix)]
const SIGNAL_PENDING: u8 = 0;
#[cfg(unix)]
const SIGNAL_CLAIMED: u8 = 1;
#[cfg(unix)]
const SIGNAL_CANCELLED: u8 = 2;

/// Cancels its request when the caller stops waiting.
#[cfg(unix)]
struct CancelOnDrop(Arc<std::sync::atomic::AtomicU8>);

#[cfg(unix)]
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(
            SIGNAL_PENDING,
            SIGNAL_CANCELLED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

mod manager;
pub use manager::*;

/// Renders one terminal screen as logical lines.
///
/// Soft-wrapped rows are joined without a separator, so a URL or a path that
/// crossed the 120th column reads as one token and one scrub sees the whole
/// secret. A hard line keeps its leading indentation and loses only its
/// trailing blanks; the blank rows under the last line are dropped.
fn render_screen(screen: &vt100::Screen) -> ProcessScreen {
    let (rows, cols) = screen.size();
    let rows = rows.get();
    let cols = cols.get();
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for row in 0..rows {
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            // A wide character owns its second cell; writing that
            // continuation again would duplicate the character.
            if cell.is_wide_continuation() {
                continue;
            }
            if cell.has_contents() {
                let contents = cell.contents();
                // A cell can hold a base character and unlimited combining
                // marks; one malicious cell must not grow the snapshot without
                // bound.
                let end = floor_char_boundary(contents, MAX_CELL_BYTES);
                current.push_str(&contents[..end]);
            } else {
                current.push(' ');
            }
        }
        // A wrapped row continues on the next one: no hard line break, and no
        // trailing-blank trimming that would break a wrapped token.
        if screen.row_wrapped(row) {
            continue;
        }
        lines.push(current.trim_end().to_owned());
        current.clear();
    }
    if !current.is_empty() {
        lines.push(current.trim_end().to_owned());
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let mut content = lines.join("\n");
    let end = floor_char_boundary(&content, MAX_READ_BYTES);
    content.truncate(end);
    let (cursor_row, cursor_col) = screen.cursor_position();
    ProcessScreen {
        columns: cols,
        rows,
        cursor_row,
        cursor_col,
        hash: screen_hash(&content),
        content,
    }
}

/// Hashes only the rendered text.
///
/// Cursor position, its blink state, colors, and the window title are all
/// deliberately left out: a terminal that only blinks its cursor is idle, and
/// an animated title must not keep a watch from firing.
fn screen_hash(content: &str) -> u64 {
    let digest = Sha256::digest(content.as_bytes());
    u64::from_be_bytes(
        digest[..8]
            .try_into()
            .expect("a SHA-256 digest holds at least eight bytes"),
    )
}

/// Cuts `limit` down to the nearest character boundary of `text`.
fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut limit = limit.min(text.len());
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit
}

/// The name of the signal that ended one process, for an exit event.
#[cfg(unix)]
fn signal_name(signal: i32) -> String {
    let name = match signal {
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
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        _ => return format!("signal {signal}"),
    };
    name.to_owned()
}

/// The name of the signal that ended one process, for an exit event.
#[cfg(not(unix))]
fn signal_name(signal: i32) -> String {
    format!("signal {signal}")
}

/// Cleans one background session's display label.
///
/// A label is shown to a person, so control and bidirectional formatting
/// characters are removed rather than escaped: a Bot must not be able to make
/// the process list read differently from what it is.
fn clean_label(label: Option<&str>) -> Option<String> {
    let label = label?;
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
        .take(MAX_LABEL_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

/// Returns the note one signal's answer carries, when it has one.
///
/// Only an interrupt can end a session's whole tree on a platform without a
/// console: an end-of-file closes the input and leaves the process running, so
/// it carries no note.
fn signal_note(windows: bool, pty: bool, signal: ProcessSignal) -> Option<String> {
    match signal {
        ProcessSignal::Interrupt => interrupt_note(windows, pty),
        ProcessSignal::Eof => None,
    }
}

/// Returns the note an interrupt answers on a platform without a console.
///
/// A Windows pipe session cannot receive Ctrl-C the way a terminal can, so
/// the interrupt ends its whole process tree. The reply says so: the Model
/// must not keep reading a session it just killed.
fn interrupt_note(windows: bool, pty: bool) -> Option<String> {
    (windows && !pty).then(|| {
        "on this platform an interrupt ends the session's whole process tree, so the session has ended"
            .to_owned()
    })
}

/// Builds one answer chunk from a ring.
///
/// `closed` is the stream's write side. The end marker is a property of this
/// page: it is true only when the write side is closed *and* the cursor this
/// page stops at is the stream's last byte. A closed stream can still have
/// unread pages, and a page that ends inside a multi-byte character is not the
/// end of the text: only the page that takes in the last byte may flush an
/// incomplete sequence, so the character is carried to the next page instead
/// of being replaced in the middle of the stream. A page the decoder leaves
/// early, at an invalid byte, is not the end either: the bytes it left wait
/// for the next page even though this one took in every remaining byte.
fn chunk(ring: &Ring, cursor: u64, budget: usize, closed: bool) -> Result<Chunk, String> {
    let (start, bytes, lost) = ring.read(cursor, budget)?;
    let reaches_last = start + bytes.len() as u64 == ring.total;
    let at_stream_end = closed && reaches_last;
    let (text, consumed) = decode(&bytes, at_stream_end);
    let next_cursor = start + consumed as u64;
    let at_end = closed && next_cursor == ring.total;
    Ok(Chunk {
        cursor,
        next_cursor,
        text,
        lost_bytes: lost,
        at_end,
        full_output_path: (lost > 0)
            .then(|| ring.spill_path().map(str::to_owned))
            .flatten(),
    })
}

/// Decodes one stream's bytes, keeping an incomplete character for later.
///
/// A read answers text, so a byte sequence that ends in the middle of one
/// character waits for the rest of it instead of returning a replacement. An
/// invalid sequence that cannot become a character is replaced and passed on,
/// so a binary stream cannot stall the cursor.
fn decode(bytes: &[u8], at_end: bool) -> (String, usize) {
    if bytes.is_empty() {
        return (String::new(), 0);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => (neha::computer::sanitize_nul(text.to_owned()), bytes.len()),
        Err(error) => {
            let valid = error.valid_up_to();
            match error.error_len() {
                // A sequence that can never be valid: replace it and continue.
                Some(length) => {
                    let end = (valid + length).min(bytes.len());
                    (neha::computer::decode_utf8_lossy(&bytes[..end]), end)
                }
                // An unfinished sequence at the end: keep it for the next read,
                // unless the stream is over and it will never finish.
                None if at_end => (neha::computer::decode_utf8_lossy(bytes), bytes.len()),
                None => (neha::computer::decode_utf8_lossy(&bytes[..valid]), valid),
            }
        }
    }
}

/// Decodes one stream's newest tail for a one-shot snapshot.
///
/// The tail usually begins in the middle of whatever the ring evicted last: an
/// overwritten window of Chinese text starts on a continuation byte
/// (`0x80..=0xBF`) two times out of three. The cursor decoder stops at the
/// first byte it cannot complete, which would throw away the other 16,383
/// readable bytes. A snapshot has no next page to carry a partial character
/// to, so the orphaned continuation bytes (at most the three a four-byte
/// character owns) are skipped and the rest is decoded whole; an invalid byte
/// inside the tail becomes a replacement character without truncating what
/// follows it.
fn decode_tail_lossy(bytes: &[u8]) -> String {
    let skip = bytes
        .iter()
        .take(3)
        .take_while(|byte| (0x80..=0xBF).contains(*byte))
        .count();
    neha::computer::decode_utf8_lossy(&bytes[skip..])
}

/// Whether a process with this id still exists, by the platform's own account.
///
/// Only the tests use it, in place of a filesystem such as `/proc`: a
/// platform without it would answer "gone" for every process, and a test
/// that relies on the file would prove nothing there.
#[cfg(any(test, feature = "test-support"))]
#[allow(unsafe_code)]
pub fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal zero checks that the process exists and changes
        // nothing about it. A refusal other than "no such process" means the
        // process is there and belongs to someone else.
        let result = unsafe { libc::kill(pid as i32, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::STILL_ACTIVE;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: the call takes a process id and flags only, and answers an
        // owned handle or null.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        let mut code = 0;
        // SAFETY: `process` is the live handle this function just opened and
        // `code` is a valid `u32` for the API to fill.
        let queried = unsafe { GetExitCodeProcess(process, &mut code) };
        // SAFETY: the handle is owned here and is not used after this call.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(process) };
        queried != 0 && code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Waits until a file names a process id, and returns it.
///
/// Only the tests use it. A command creates its pid file before it writes the
/// id, so a test that only waits for the file to exist can read it empty.
#[cfg(any(test, feature = "test-support"))]
pub async fn wait_for_pid(path: &std::path::Path) -> u32 {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's process names itself in {path:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Waits until no process has this id any more. Only the tests use it.
#[cfg(any(test, feature = "test-support"))]
pub async fn wait_for_exit(pid: u32) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while process_alive(pid) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process {pid} ends before the test's deadline"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod background_tests;
