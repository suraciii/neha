//! Process lifetime, cleanup, and bounded output for the in-process Computer
//! runtime.
//!
//! The shell module builds and spawns the command. This module owns the child
//! from there: its in-flight registration, time limit, process-tree cleanup,
//! output draining, and bounded result.

use std::future::Future;
use std::pin::Pin;
#[cfg(all(test, target_os = "linux"))]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

#[cfg(windows)]
use std::sync::atomic::AtomicBool;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::Child;

use super::output_spill::{OutputSpill, SpillTarget, format_spill_bytes};
use crate::action::{ActionResult, ActionStatus};
use crate::output::{
    HEAD_BYTES, ShellExit, ShellOutcome, ShellStream, TAIL_BYTES, render_shell, shell_result,
};
#[cfg(windows)]
use neha_sandbox::win32::JobObject;

// `Identity` is shared with `neha-sandbox`; this re-export keeps the
// `local::process::Identity` path used across the Computer's session code.
pub(crate) use neha_sandbox::Identity;

pub use neha::computer::DEFAULT_TIMEOUT;
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Reads the exit of a finished local process.
fn shell_exit_from_status(status: &std::process::ExitStatus) -> ShellExit {
    if let Some(code) = status.code() {
        return ShellExit::Code(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;

        if let Some(signal) = status.signal() {
            return ShellExit::Signal {
                number: signal,
                name: signal_name(signal),
            };
        }
    }
    ShellExit::Missing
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

/// Formats a shell spawn failure, adding the Linux cgroup PID watermark when
/// the kernel refused the fork because that limit was reached.
pub(super) fn spawn_error(error: &std::io::Error) -> String {
    #[cfg(target_os = "linux")]
    if error.raw_os_error() == Some(libc::EAGAIN)
        && let (Ok(current), Ok(max)) = (
            std::fs::read_to_string("/sys/fs/cgroup/pids.current"),
            std::fs::read_to_string("/sys/fs/cgroup/pids.max"),
        )
    {
        return format!(
            "cannot start a shell: {error} (pids: {}/{}; stop background processes and retry)",
            current.trim(),
            max.trim()
        );
    }
    format!("cannot start a shell: {error}")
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
    spill: Option<SpillTarget>,
    uses_subreaper_wrapper: bool,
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
            spill,
            uses_subreaper_wrapper,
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
    pub(super) spill: Option<SpillTarget>,
    pub(super) uses_subreaper_wrapper: bool,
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
        spill,
        uses_subreaper_wrapper,
    } = shell;
    let stem = spill
        .as_ref()
        .map(|_| format!("shell-{}", neha::id::Id::new()));
    let stdout_spill = spill
        .clone()
        .zip(stem.as_deref())
        .map(|(target, stem)| OutputSpill::new(target, stem, "stdout"));
    let stderr_spill = spill
        .zip(stem.as_deref())
        .map(|(target, stem)| OutputSpill::new(target, stem, "stderr"));
    let stdout_task =
        stdout.map(|stdout| tokio::spawn(read_shell_stream_with_spill(stdout, stdout_spill)));
    #[cfg(windows)]
    let stderr_task =
        stderr.map(|stderr| tokio::spawn(read_windows_stderr_stream(stderr, stderr_spill)));
    #[cfg(not(windows))]
    let stderr_task =
        stderr.map(|stderr| tokio::spawn(read_shell_stream_with_spill(stderr, stderr_spill)));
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
    let killed_group = kill_group(pid);
    let canceled = in_flight.finish();
    let grace = if timed_out {
        DRAIN_GRACE
    } else {
        deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .clamp(Duration::from_millis(50), DRAIN_GRACE)
    };
    let (stdout, stdout_spill_path, stdout_lost) = drain(stdout_task, grace).await;
    let (stderr, stderr_spill_path, stderr_lost) = drain(stderr_task, grace).await;
    let outcome = ShellOutcome {
        exit: status
            .as_ref()
            .map_or(ShellExit::Missing, shell_exit_from_status),
        timed_out,
        stdout_lost,
        drain_lost: stdout_lost || stderr_lost,
    };
    let mut output = render_shell(&stdout, &stderr, &outcome, timeout);
    // Non-wrapper Unix shells (Managed Worker / macOS) surface a notice when
    // `kill_group` reached leftover children after a normal exit. Hosted
    // bubblewrap containers reap inside their own PID namespace (`--unshare-pid
    // --new-session`) and Windows reaps via Job Objects, so neither emits here.
    if !timed_out && !canceled && !uses_subreaper_wrapper && killed_group {
        if !output.text.is_empty() && !output.text.ends_with('\n') {
            output.text.push('\n');
        }
        output.text.push_str(
            "[neha] terminated background process(es) left behind on exit; '&'/'nohup'/'setsid' \
             do not survive command exit. Run the command in the foreground via \
             process_start(background: true).\n",
        );
    }
    if output.truncated {
        if let Some(path) = stdout_spill_path {
            output.text.push_str(&format!(
                "[full stdout: {path} ({}); use read_file(offset, limit) or shell]\n",
                format_spill_bytes(stdout.total())
            ));
        }
        if let Some(path) = stderr_spill_path {
            output.text.push_str(&format!(
                "[full stderr: {path} ({}); use read_file(offset, limit) or shell]\n",
                format_spill_bytes(stderr.total())
            ));
        }
    }
    if !timed_out && canceled {
        return ActionResult {
            status: ActionStatus::Failed,
            output,
            error: Some("the command was cancelled".to_owned()),
            usage: Box::new(neha::usage::Usage::default()),
        };
    }
    shell_result(output, &outcome)
}

fn push_shell_chunk(stream: &mut ShellStream, spill: Option<&mut OutputSpill>, bytes: &[u8]) {
    if let Some(spill) = spill {
        if spill.is_active() {
            spill.push(bytes);
        } else if stream.total().saturating_add(bytes.len() as u64)
            > (HEAD_BYTES + TAIL_BYTES) as u64
            && let Some(prior) = stream.retained_full()
        {
            spill.spill_initial_and_chunk(&prior, bytes);
        }
    }
    stream.push(bytes);
}

async fn read_shell_stream_with_spill(
    mut reader: impl AsyncRead + Unpin,
    mut spill: Option<OutputSpill>,
) -> std::io::Result<(ShellStream, Option<String>)> {
    let mut stream = ShellStream::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        push_shell_chunk(&mut stream, spill.as_mut(), &buffer[..read]);
    }
    let path = spill.as_mut().and_then(|spill| {
        spill.finish();
        spill.shown_path().map(str::to_owned)
    });
    Ok((stream, path))
}

/// Reads Windows stderr through [`super::clixml::ClixmlDecoder`] into a bounded
/// [`ShellStream`], so PowerShell `-EncodedCommand` errors arrive as plain text
/// instead of CLIXML/ANSI noise.
#[cfg(windows)]
async fn read_windows_stderr_stream(
    mut reader: impl AsyncRead + Unpin,
    mut spill: Option<OutputSpill>,
) -> std::io::Result<(ShellStream, Option<String>)> {
    let mut stream = ShellStream::new();
    let mut decoder = super::clixml::ClixmlDecoder::new();
    let mut buffer = [0_u8; 8 * 1024];
    let mut decoded = Vec::new();
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        decoded.clear();
        decoder.push(&buffer[..read], &mut decoded);
        if !decoded.is_empty() {
            push_shell_chunk(&mut stream, spill.as_mut(), &decoded);
        }
    }
    decoded.clear();
    decoder.finish(&mut decoded);
    if !decoded.is_empty() {
        push_shell_chunk(&mut stream, spill.as_mut(), &decoded);
    }
    let path = spill.as_mut().and_then(|spill| {
        spill.finish();
        spill.shown_path().map(str::to_owned)
    });
    Ok((stream, path))
}

/// Marks the shell whose process group is running until it is gone.
pub(super) struct InFlight<'a> {
    slot: &'a AtomicU32,
    pid: u32,
    #[cfg(target_os = "macos")]
    tree: neha_sandbox::darwin_process::Tree,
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
        let tree = neha_sandbox::darwin_process::Tree::new(pid);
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

type StreamDrainTask = tokio::task::JoinHandle<std::io::Result<(ShellStream, Option<String>)>>;

async fn drain(
    task: Option<StreamDrainTask>,
    grace: Duration,
) -> (ShellStream, Option<String>, bool) {
    let Some(task) = task else {
        return (ShellStream::new(), None, false);
    };
    let abort = task.abort_handle();
    match tokio::time::timeout(grace, task).await {
        Ok(Ok(Ok((stream, path)))) => (stream, path, false),
        Ok(_) => (ShellStream::new(), None, true),
        Err(_) => {
            abort.abort();
            (ShellStream::new(), None, true)
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub(super) fn kill_group(pid: Option<u32>) -> bool {
    if let Some(pid) = pid {
        // The child was spawned as its own process group leader. After `wait`
        // reaps the leader, `kill(-pid, SIGKILL) == 0` means the signal
        // reached at least one leftover process in the group.
        unsafe { libc::kill(-(pid as i32), libc::SIGKILL) == 0 }
    } else {
        false
    }
}

/// Delivers one signal to a session's process group.
///
/// Only the task that owns the unreaped `Child` calls this: the leader's id is
/// still reserved, so the group it names is the session's and cannot belong to
/// a reused process id.
#[cfg(unix)]
#[allow(unsafe_code)]
pub(super) fn signal_group(pid: u32, signal: i32) -> std::io::Result<()> {
    // SAFETY: the caller owns the leader, so this group is the session's.
    let outcome = unsafe { libc::kill(-(pid as i32), signal) };
    if outcome == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn kill_group(_pid: Option<u32>) -> bool {
    // The Windows shell's Job Object owns the whole tree. Its owner closes the
    // job on every exit path; there is no parent-link walk or taskkill fallback.
    false
}

#[cfg(all(not(unix), not(windows)))]
fn kill_group(_pid: Option<u32>) -> bool {
    false
}

/// Kills one shell and every process below it.
///
/// A fenced shell dies with its bubblewrap namespace and a shell's own group
/// with it, but an unsandboxed command can move a descendant to another process
/// group (a `setsid` daemon) or double-fork it out of reach of the group signal.
/// The descendants are recorded before the group goes, while their parent links
/// still exist, and killed after it; the recorded start time refuses a process
/// id the kernel reused in between.
///
/// A process whose start time cannot be read is skipped, as it always was:
/// this path signals only what it can vouch for.
pub(super) fn kill_tree(pid: Option<u32>) {
    kill_tree_inner(pid, true);
}

/// Kills one shell's recorded descendants without signalling its process group.
///
/// A managed session's group is signalled only by the task that owns its
/// `Child`: that task can hold the leader unreaped, so a group signal it sends
/// cannot name a process id the kernel has already reused. Every other caller
/// of this module's signals can race a reap, so it stays off the group.
#[cfg(unix)]
pub(super) fn kill_descendants(pid: Option<u32>) {
    kill_tree_inner(pid, false);
}

#[allow(unsafe_code)]
fn kill_tree_inner(pid: Option<u32>, group: bool) {
    let Some(pid) = pid else {
        return;
    };
    #[cfg(target_os = "linux")]
    let descendants = process_descendants(pid);
    #[cfg(target_os = "macos")]
    let mut descendants = neha_sandbox::darwin_process::Tree::new(pid);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        // No process table walk here; the Windows Job owns the tree.
        let _ = (pid, group);
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if group {
            kill_group(Some(pid));
        } else {
            // No group signal here, so the leader itself is named.
            // SAFETY: the caller checked this pid's identity and cannot have reaped
            // it in between, so the number still names the session's leader.
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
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
#[cfg(target_os = "linux")]
fn process_parent_and_start(pid: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parent_and_start(&stat)
}

/// A process's parent and start time from the contents of `/proc/<pid>/stat`.
///
/// The command name is parenthesized and may itself hold spaces or `)`, so the
/// fields are read after its last `)`.
#[cfg(target_os = "linux")]
fn parent_and_start(stat: &str) -> Option<(u32, u64)> {
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    // `starttime` is the 22nd field of /proc/<pid>/stat; `state` and `ppid` are
    // the 3rd and 4th, so it is the 18th field after `ppid`.
    let start_time = fields.nth(17)?.parse().ok()?;
    Some((parent, start_time))
}

/// Returns a process's start time from `/proc`, or `None` when it cannot be
/// read.
///
/// `kill_tree` uses it to refuse a process id the kernel reused. A session
/// asks [`process_identity`] instead, which also tells a failed read from a
/// process that is gone.
#[cfg(target_os = "linux")]
pub(super) fn process_start_time(pid: u32) -> Option<u64> {
    process_parent_and_start(pid).map(|(_, start_time)| start_time)
}

/// Reads the identity of the processes one manager and its sessions own.
///
/// A test can make this reader answer `Unknown` for its next queries, scoped
/// to the manager it belongs to: another manager's sessions never see the
/// injected failures.
#[cfg(target_os = "linux")]
#[derive(Clone, Default)]
pub(super) struct IdentityProbe {
    #[cfg(test)]
    unreadable: std::sync::Arc<AtomicUsize>,
}

#[cfg(target_os = "linux")]
impl IdentityProbe {
    /// Returns a process's start time, or why `/proc` could not give it.
    ///
    /// A missing entry means the process is gone; any other failure means this
    /// Computer cannot say, and the caller must neither signal it nor forget
    /// it.
    pub(super) fn read(&self, pid: u32) -> Identity<u64> {
        #[cfg(test)]
        {
            let mut current = self.unreadable.load(Ordering::SeqCst);
            while let Some(remaining) = current.checked_sub(1) {
                match self.unreadable.compare_exchange_weak(
                    current,
                    remaining,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => return Identity::Unknown,
                    Err(actual) => current = actual,
                }
            }
        }
        process_identity(pid)
    }

    /// Makes the next `count` identity reads answer `Unknown`. Tests only.
    /// Dropping the returned guard resets the counter to zero.
    #[cfg(test)]
    pub(super) fn fail_next(&self, count: usize) -> IdentityQueryFailureGuard<'_> {
        self.unreadable.store(count, Ordering::SeqCst);
        IdentityQueryFailureGuard { probe: self }
    }
}

/// Resets [`IdentityProbe`]'s injected failures when dropped so a panicking
/// test cannot leave an unreadable identity behind.
#[cfg(all(test, target_os = "linux"))]
#[must_use]
pub(super) struct IdentityQueryFailureGuard<'a> {
    probe: &'a IdentityProbe,
}

#[cfg(all(test, target_os = "linux"))]
impl Drop for IdentityQueryFailureGuard<'_> {
    fn drop(&mut self) {
        self.probe.unreadable.store(0, Ordering::SeqCst);
    }
}

/// Returns a process's start time, or why `/proc` could not give it.
///
/// A missing entry means the process is gone; any other failure means this
/// Computer cannot say, and the caller must neither signal it nor forget it.
#[cfg(target_os = "linux")]
pub(super) fn process_identity(pid: u32) -> Identity<u64> {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Identity::Gone,
        Err(_) => return Identity::Unknown,
    };
    match parent_and_start(&stat) {
        Some((_, start_time)) => Identity::Live(start_time),
        None => Identity::Unknown,
    }
}

#[cfg(test)]
mod shell_result_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_finished_process_maps_code_and_signal_exits() {
        use std::os::unix::process::ExitStatusExt as _;

        assert_eq!(
            shell_exit_from_status(&std::process::ExitStatus::from_raw(0x0100)),
            ShellExit::Code(1)
        );
        assert_eq!(
            shell_exit_from_status(&std::process::ExitStatus::from_raw(9)),
            ShellExit::Signal {
                number: 9,
                name: "SIGKILL",
            }
        );
    }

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
        let stdout = ShellStream::new();
        let stderr = ShellStream::new();
        let output = render_shell(
            &stdout,
            &stderr,
            &ShellOutcome {
                exit: ShellExit::NamedSignal("SIGTERM".to_owned()),
                ..ShellOutcome::default()
            },
            Duration::from_secs(30),
        );
        assert!(output.shell.is_none());
    }
}
