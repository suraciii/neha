//! Process lifetime, cleanup, and bounded output for the in-process Computer
//! runtime.
//!
//! The shell module builds and spawns the command. This module owns the child
//! from there: its in-flight registration, time limit, process-tree cleanup,
//! output draining, and bounded result.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

#[cfg(windows)]
use std::sync::atomic::AtomicBool;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::Child;

use crate::action::{ActionResult, ActionStatus, ToolOutput};
use crate::output::{HEAD_BYTES, TAIL_BYTES};
#[cfg(windows)]
use crate::win32::JobObject;

/// The time a shell command may run before its process group is killed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DRAIN_GRACE: Duration = Duration::from_secs(2);
const MAX_SHELL_STDOUT_BYTES: usize = 1024 * 1024;

/// Formats a shell spawn failure, adding the Linux cgroup PID watermark when
/// the kernel refused the fork because that limit was reached.
pub(super) fn spawn_error(error: &std::io::Error) -> String {
    let mut message = format!("cannot start a shell: {error}");
    #[cfg(target_os = "linux")]
    if error.raw_os_error() == Some(libc::EAGAIN)
        && let (Ok(current), Ok(max)) = (
            std::fs::read_to_string("/sys/fs/cgroup/pids.current"),
            std::fs::read_to_string("/sys/fs/cgroup/pids.max"),
        )
    {
        message.push_str(&format!(
            " (pids: {}/{}; stop background processes and retry)",
            current.trim(),
            max.trim()
        ));
    }
    message
}

/// One registered Windows shell and the cancellation flag its result consumes.
#[cfg(windows)]
#[derive(Clone)]
pub(super) struct ActiveShell {
    pub(super) pid: u32,
    pub(super) job: JobObject,
    pub(super) canceled: Arc<AtomicBool>,
}

#[cfg(windows)]
impl ActiveShell {
    pub(super) fn new(pid: u32, job: JobObject) -> Self {
        Self {
            pid,
            job,
            canceled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }
}

/// Runs one spawned shell child and collects its bounded result.
///
/// The guard owns the shell until this task disarms it after its own cleanup.
/// A future dropped mid-run (a closed channel, a shut-down worker) then finds
/// the pid still registered and ends the whole process tree before the child
/// below it is released.
pub(super) async fn run(
    mut child: Child,
    in_flight: InFlight<'_>,
    timeout: Duration,
) -> ActionResult {
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout = stdout.map(|stdout| Box::pin(stdout) as BoxedRead);
    let stderr = stderr.map(|stderr| Box::pin(stderr) as BoxedRead);
    let wait = tokio::spawn(async move { child.wait().await });
    let wait = Box::pin(async move {
        wait.await
            .map_err(|error| std::io::Error::other(error.to_string()))?
    });
    run_running(
        RunningShell {
            pid,
            stdout,
            stderr,
            wait,
        },
        in_flight,
        timeout,
    )
    .await
}

pub(super) type BoxedRead = Pin<Box<dyn AsyncRead + Send>>;
pub(super) type BoxedWait =
    Pin<Box<dyn Future<Output = std::io::Result<std::process::ExitStatus>> + Send>>;

/// One spawned shell's process handle, pipes, and exit future.
pub(super) struct RunningShell {
    pub(super) pid: Option<u32>,
    pub(super) stdout: Option<BoxedRead>,
    pub(super) stderr: Option<BoxedRead>,
    pub(super) wait: BoxedWait,
}

/// Runs one spawned shell child and collects its bounded result.
pub(super) async fn run_running(
    shell: RunningShell,
    mut in_flight: InFlight<'_>,
    timeout: Duration,
) -> ActionResult {
    let RunningShell {
        pid,
        stdout,
        stderr,
        wait,
    } = shell;
    let stdout_task = stdout.map(|stdout| tokio::spawn(read_bounded(stdout)));
    let stderr_task = stderr.map(|stderr| tokio::spawn(read_bounded(stderr)));
    let deadline = tokio::time::Instant::now() + timeout;

    let mut timed_out = false;
    #[cfg(target_os = "macos")]
    let wait = in_flight.tree.observe(wait);
    let status = match tokio::time::timeout_at(deadline, wait).await {
        Ok(Ok(status)) => Some(status),
        Ok(Err(error)) => {
            kill_tree(pid);
            in_flight.finish();
            return ActionResult::failed(format!("the shell failed: {error}"));
        }
        Err(_) => {
            timed_out = true;
            kill_tree(pid);
            in_flight.close_job();
            // The wait future was consumed by `timeout_at`; the Job has ended
            // the process, and the operating system reaps its handle.
            None
        }
    };
    // The shell may have left children holding the pipes open. The
    // command is over, so the group goes; the readers then drain what
    // the pipes still hold. A full-access shell's wrapper has already
    // ended the descendants that left its process group. The tree is
    // cleaned here, so the guard no longer owns it.
    kill_group(pid);
    let canceled = in_flight.finish();
    let grace = if timed_out {
        DRAIN_GRACE
    } else {
        deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .clamp(Duration::from_millis(50), DRAIN_GRACE)
    };
    let (stdout, stdout_lost) = drain(stdout_task, grace).await;
    let (stderr, stderr_lost) = drain(stderr_task, grace).await;
    let output = render_shell_output(
        &stdout,
        &stderr,
        status.as_ref(),
        timeout,
        timed_out,
        stdout_lost,
        stdout_lost || stderr_lost,
    );
    if timed_out {
        return ActionResult {
            status: ActionStatus::TimedOut,
            output,
            error: Some("timed out".to_owned()),
        };
    }
    if canceled {
        return ActionResult {
            status: ActionStatus::Failed,
            output,
            error: Some("the command was cancelled".to_owned()),
        };
    }
    if status
        .as_ref()
        .is_some_and(std::process::ExitStatus::success)
    {
        ActionResult::succeeded(output)
    } else {
        let reason = status
            .as_ref()
            .and_then(std::process::ExitStatus::code)
            .map_or_else(
                || "the command was terminated by a signal".to_owned(),
                |code| format!("the command exited with code {code}"),
            );
        ActionResult {
            status: ActionStatus::Failed,
            output,
            error: Some(reason),
        }
    }
}

/// Marks the shell whose process group is running until it is gone.
pub(super) struct InFlight<'a> {
    slot: &'a AtomicU32,
    pid: u32,
    #[cfg(target_os = "macos")]
    tree: super::darwin_process::Tree,
    #[cfg(windows)]
    active: ActiveShell,
    #[cfg(windows)]
    jobs: &'a Mutex<Option<ActiveShell>>,
}

impl<'a> InFlight<'a> {
    #[cfg(windows)]
    pub(super) fn start(
        slot: &'a AtomicU32,
        active: ActiveShell,
        jobs: &'a Mutex<Option<ActiveShell>>,
    ) -> Self {
        let mut registered = jobs.lock().unwrap_or_else(|error| error.into_inner());
        // The slot and job become visible together to `cancel_in_flight`,
        // which takes the same lock before reading either one.
        slot.store(active.pid, Ordering::SeqCst);
        *registered = Some(active.clone());
        Self {
            slot,
            pid: active.pid,
            active,
            jobs,
        }
    }

    #[cfg(not(windows))]
    pub(super) fn start(slot: &'a AtomicU32, pid: Option<u32>) -> Self {
        let pid = pid.unwrap_or(0);
        #[cfg(target_os = "macos")]
        let tree = super::darwin_process::Tree::new(pid);
        slot.store(pid, Ordering::SeqCst);
        Self {
            slot,
            pid,
            #[cfg(target_os = "macos")]
            tree,
        }
    }

    /// Closes this shell's job without disarming its in-flight slot.
    #[cfg(windows)]
    fn close_job(&mut self) {
        self.active.job.close();
        let mut jobs = self.jobs.lock().unwrap_or_else(|error| error.into_inner());
        let owns_slot = jobs
            .as_ref()
            .is_some_and(|active| active.pid == self.pid && self.active.job.same(&active.job));
        if owns_slot {
            *jobs = None;
        }
    }

    #[cfg(not(windows))]
    fn close_job(&mut self) {}

    #[cfg(windows)]
    fn canceled(&self) -> bool {
        self.active.canceled()
    }

    #[cfg(not(windows))]
    fn canceled(&self) -> bool {
        false
    }

    /// Marks the shell finished and its process tree already cleaned by the
    /// caller, so dropping the guard kills nothing.
    fn disarm(&mut self) -> bool {
        self.slot
            .compare_exchange(self.pid, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Marks the shell finished after closing its job and cleaning its tree.
    ///
    /// Returns true when cancellation won the in-flight slot, even if the
    /// child exited zero before the canceled flag was published.
    pub(super) fn finish(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        self.tree.finish();
        let disarmed = self.disarm();
        self.close_job();
        !disarmed || self.canceled()
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        // Whoever takes the pid from the slot owns the cleanup: the running
        // task disarms after its own kill, a cancel takes the slot first, and
        // a future dropped mid-run lands here. A second taker sees the slot
        // empty and does nothing, so every path cleans once.
        if self
            .slot
            .compare_exchange(self.pid, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.close_job();
            kill_tree(Some(self.pid));
        }
        #[cfg(target_os = "macos")]
        self.tree.finish();
    }
}

impl Default for Bounded {
    fn default() -> Self {
        Self {
            head: Vec::new(),
            tail: std::collections::VecDeque::new(),
            total: 0,
            raw: Vec::new(),
            raw_complete: true,
        }
    }
}

struct Bounded {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    total: u64,
    raw: Vec<u8>,
    raw_complete: bool,
}

impl Bounded {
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
        let length = length.min(self.total as usize);
        if length == 0 {
            return Vec::new();
        }
        if length <= self.tail.len() {
            return self
                .tail
                .iter()
                .skip(self.tail.len() - length)
                .copied()
                .collect();
        }
        let from_head = length - self.tail.len();
        let mut bytes = self.head[self.head.len() - from_head..].to_vec();
        bytes.extend(self.tail.iter().copied());
        bytes
    }
}

fn render_shell_output(
    stdout: &Bounded,
    stderr: &Bounded,
    status: Option<&std::process::ExitStatus>,
    timeout: Duration,
    timed_out: bool,
    stdout_lost: bool,
    drain_lost: bool,
) -> ToolOutput {
    let exit_code = status.and_then(std::process::ExitStatus::code);
    let shell =
        (!timed_out && !stdout_lost && stdout.raw_complete && exit_code.is_some()).then(|| {
            Box::new(crate::action::ShellOutput {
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
    let exit = status.map_or_else(|| "none".to_owned(), exit_status_text);
    text.push_str(&format!("exit code: {exit}\n"));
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
    if head_stdout > 0 {
        text.push_str("stdout:\n");
        text.push_str(&String::from_utf8_lossy(&stdout.prefix(head_stdout)));
        text.push('\n');
    }
    if head_stderr > 0 {
        text.push_str("stderr:\n");
        text.push_str(&String::from_utf8_lossy(&stderr.prefix(head_stderr)));
        text.push('\n');
    }
    let omitted = total
        .saturating_sub(head_stdout as u64 + head_stderr as u64)
        .saturating_sub(tail_stdout as u64 + tail_stderr as u64);
    text.push_str(&format!("[... {omitted} bytes omitted ...]\n"));
    if tail_stdout > 0 {
        text.push_str("stdout tail:\n");
        text.push_str(&String::from_utf8_lossy(&stdout.suffix(tail_stdout)));
        text.push('\n');
    }
    if tail_stderr > 0 {
        text.push_str("stderr tail:\n");
        text.push_str(&String::from_utf8_lossy(&stderr.suffix(tail_stderr)));
        text.push('\n');
    }

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
        shell,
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

/// Renders an exit status, including the Unix signal and its common name.
fn exit_status_text(status: &std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return code.to_string();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;

        if let Some(signal) = status.signal() {
            return format!("none (killed by signal {signal} / {})", signal_name(signal));
        }
    }
    "none".to_owned()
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

async fn read_bounded(mut reader: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Bounded> {
    let mut bounded = Bounded::default();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        bounded.total = bounded.total.saturating_add(read as u64);
        if bounded.raw_complete {
            if bounded.raw.len().saturating_add(read) > MAX_SHELL_STDOUT_BYTES {
                bounded.raw_complete = false;
                bounded.raw.clear();
            } else {
                bounded.raw.extend_from_slice(&buffer[..read]);
            }
        }
        let mut rest = &buffer[..read];
        if bounded.head.len() < HEAD_BYTES {
            let room = HEAD_BYTES - bounded.head.len();
            let take = rest.len().min(room);
            bounded.head.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        for byte in rest {
            if bounded.tail.len() == TAIL_BYTES {
                bounded.tail.pop_front();
            }
            bounded.tail.push_back(*byte);
        }
    }

    Ok(bounded)
}

async fn drain(
    task: Option<tokio::task::JoinHandle<std::io::Result<Bounded>>>,
    grace: Duration,
) -> (Bounded, bool) {
    let Some(task) = task else {
        return (Bounded::default(), false);
    };
    let abort = task.abort_handle();
    match tokio::time::timeout(grace, task).await {
        Ok(Ok(Ok(bounded))) => (bounded, false),
        Ok(_) => (Bounded::default(), true),
        Err(_) => {
            abort.abort();
            (Bounded::default(), true)
        }
    }
}

#[cfg(unix)]
fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        // The child was spawned as its own process group leader.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
fn kill_group(_pid: Option<u32>) {
    // The Windows shell's Job Object owns the whole tree. Its owner closes the
    // job on every exit path; there is no parent-link walk or taskkill fallback.
}

#[cfg(all(not(unix), not(windows)))]
fn kill_group(_pid: Option<u32>) {}

/// Kills one shell and every process below it.
///
/// A fenced shell dies with its bubblewrap namespace and a shell's own group
/// with it, but an unsandboxed command can move a descendant to another process
/// group (a `setsid` daemon) or double-fork it out of reach of the group signal.
/// The descendants are recorded before the group goes, while their parent links
/// still exist, and killed after it; the recorded start time refuses a process
/// id the kernel reused in between.
pub(super) fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    #[cfg(target_os = "linux")]
    let descendants = process_descendants(pid);
    #[cfg(target_os = "macos")]
    let mut descendants = super::darwin_process::Tree::new(pid);
    kill_group(Some(pid));
    #[cfg(target_os = "macos")]
    descendants.finish();
    #[cfg(target_os = "linux")]
    for (child, start_time) in descendants {
        if process_start_time(child) != Some(start_time) {
            continue;
        }
        // SAFETY: `child` names a live process with the recorded start time, so
        // it is the descendant the snapshot saw and not a reused process id.
        unsafe {
            libc::kill(child as i32, libc::SIGKILL);
        }
    }
}

/// Returns the live descendants of `root` and their start times.
///
/// A `/proc` snapshot is what lets an unsandboxed shell's whole tree be found:
/// the parent links name every process, including one in its own process group.
/// A machine without `/proc` records nothing and falls back to the group.
#[cfg(target_os = "linux")]
fn process_descendants(root: u32) -> Vec<(u32, u64)> {
    let mut parents: std::collections::HashMap<u32, (u32, u64)> = std::collections::HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(parent) = process_parent_and_start(pid) {
            parents.insert(pid, parent);
        }
    }
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for (pid, (parent, _)) in &parents {
        children.entry(*parent).or_default().push(*pid);
    }
    let mut descendants = Vec::new();
    let mut seen = std::collections::HashSet::from([root]);
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        let Some(kids) = children.get(&parent) else {
            continue;
        };
        for child in kids {
            if !seen.insert(*child) {
                continue;
            }
            if let Some((_, start_time)) = parents.get(child) {
                descendants.push((*child, *start_time));
            }
            frontier.push(*child);
        }
    }

    descendants
}

/// A process's parent and start time from one `/proc/<pid>/stat` snapshot.
///
/// The command name is parenthesized and may itself hold spaces or `)`, so the
/// fields are read after its last `)`.
#[cfg(target_os = "linux")]
fn process_parent_and_start(pid: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    // `starttime` is the 22nd field of /proc/<pid>/stat; `state` and `ppid` are
    // the 3rd and 4th, so it is the 18th field after `ppid`.
    let start_time = fields.nth(17)?.parse().ok()?;

    Some((parent, start_time))
}

/// Returns a process's start time from `/proc`, or `None` when it is gone.
#[cfg(target_os = "linux")]
fn process_start_time(pid: u32) -> Option<u64> {
    process_parent_and_start(pid).map(|(_, start_time)| start_time)
}

#[cfg(test)]
mod shell_result_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_nonzero_exit_is_a_structured_normal_result() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = crate::local::LocalRuntime::new(directory.path()).unwrap();
        let result = runtime.shell("printf same; exit 1").await;
        assert_eq!(result.status, ActionStatus::Failed);
        let shell = result
            .output
            .shell
            .expect("a returned shell has structured output");
        assert_eq!(shell.exit_code, Some(1));
        assert_eq!(shell.stdout, "same");
        assert!(!shell.stdout_truncated);
        assert!(shell.stdout_complete);
        assert!(shell.stdout_sha256.is_empty());
    }

    #[test]
    fn a_signal_exit_is_not_a_valid_check_baseline() {
        let stdout = Bounded::default();
        let stderr = Bounded::default();
        let output = render_shell_output(
            &stdout,
            &stderr,
            None,
            Duration::from_secs(30),
            false,
            false,
            false,
        );
        assert!(output.shell.is_none());
    }

    #[test]
    fn the_complete_stdout_stream_is_kept_for_space_redaction() {
        let mut first = Bounded::default();
        let mut second = Bounded::default();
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
