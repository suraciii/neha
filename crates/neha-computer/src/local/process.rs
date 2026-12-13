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

use tokio::io::AsyncRead;
use tokio::process::Child;

use crate::action::{ActionResult, ActionStatus};
#[cfg(test)]
use crate::output::render_shell;
use crate::output::{
    ShellExit, ShellOutcome, ShellStream, read_shell_stream, render_shell_redacted, shell_result,
};
#[cfg(windows)]
use crate::win32::JobObject;

/// The time a shell command may run before its process group is killed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DRAIN_GRACE: Duration = Duration::from_secs(2);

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
    redactor: super::cli_bridge::Redactor,
    redaction_sources: Vec<super::cli_bridge::RedactionSource>,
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
        redactor,
        redaction_sources,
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
    redactor: super::cli_bridge::Redactor,
    redaction_sources: Vec<super::cli_bridge::RedactionSource>,
) -> ActionResult {
    let RunningShell {
        pid,
        stdout,
        stderr,
        wait,
    } = shell;
    let stdout_task = stdout.map(|stdout| tokio::spawn(read_shell_stream(stdout)));
    let stderr_task = stderr.map(|stderr| tokio::spawn(read_shell_stream(stderr)));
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
    let outcome = ShellOutcome {
        exit: status
            .as_ref()
            .map_or(ShellExit::Missing, ShellExit::from_status),
        timed_out,
        stdout_lost,
        drain_lost: stdout_lost || stderr_lost,
    };
    // The command could have replaced a staged login while it ran. Re-read the
    // sources after it ends, before any output is rendered; a source that
    // cannot be read safely fails the action instead of answering plaintext.
    let redactor = match refresh_action_redactor(redactor, redaction_sources).await {
        Ok(redactor) => redactor,
        Err(error) => return ActionResult::failed(error),
    };
    let output = render_shell_redacted(&stdout, &stderr, &outcome, timeout, &redactor);
    if !timed_out && canceled {
        return ActionResult {
            status: ActionStatus::Failed,
            output,
            error: Some("the command was cancelled".to_owned()),
        };
    }
    shell_result(output, &outcome)
}

/// Re-reads every staged login before an action's output is rendered.
///
/// The file work runs off the async worker. Any unreadable source fails the
/// action: a refreshed token the daemon cannot see must not be answered raw.
async fn refresh_action_redactor(
    redactor: super::cli_bridge::Redactor,
    sources: Vec<super::cli_bridge::RedactionSource>,
) -> Result<super::cli_bridge::Redactor, String> {
    if sources.is_empty() {
        return Ok(redactor);
    }
    let refreshed =
        tokio::task::spawn_blocking(move || super::cli_bridge::refreshed_values(&sources))
            .await
            .map_err(|_| "the staged CLI login check failed".to_owned())??;
    let mut values = redactor.values().to_vec();
    values.extend(refreshed);
    Ok(super::cli_bridge::Redactor::new(values))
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

async fn drain(
    task: Option<tokio::task::JoinHandle<std::io::Result<ShellStream>>>,
    grace: Duration,
) -> (ShellStream, bool) {
    let Some(task) = task else {
        return (ShellStream::new(), false);
    };
    let abort = task.abort_handle();
    match tokio::time::timeout(grace, task).await {
        Ok(Ok(Ok(stream))) => (stream, false),
        Ok(_) => (ShellStream::new(), true),
        Err(_) => {
            abort.abort();
            (ShellStream::new(), true)
        }
    }
}

#[cfg(unix)]
pub(super) fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        // The child was spawned as its own process group leader.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

/// Delivers one signal to a session's process group.
///
/// Only the task that owns the unreaped `Child` calls this: the leader's id is
/// still reserved, so the group it names is the session's and cannot belong to
/// a reused process id.
#[cfg(unix)]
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

fn kill_tree_inner(pid: Option<u32>, group: bool) {
    let Some(pid) = pid else {
        return;
    };
    #[cfg(target_os = "linux")]
    let descendants = process_descendants(pid);
    #[cfg(target_os = "macos")]
    let mut descendants = super::darwin_process::Tree::new(pid);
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

/// What the platform could say about one process.
///
/// A caller that signals must not treat `Unknown` as `Gone`: a query that
/// failed says nothing about the process, which may well be alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Identity<T> {
    /// The process exists and carries this identity.
    Live(T),
    /// No such process exists, or it is not the one the caller recorded.
    Gone,
    /// The platform could not answer.
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
    Unknown,
}

impl<T> Identity<T> {
    /// Returns the same answer with the identity mapped.
    #[cfg(target_os = "macos")]
    pub(super) fn map<U>(self, change: impl FnOnce(T) -> U) -> Identity<U> {
        match self {
            Self::Live(value) => Identity::Live(change(value)),
            Self::Gone => Identity::Gone,
            Self::Unknown => Identity::Unknown,
        }
    }
}

/// How many identity queries answer `Unknown` next, for the tests.
///
/// nextest runs each test in its own process, so one test's injections never
/// reach another test's queries.
#[cfg(all(test, target_os = "linux"))]
static UNREADABLE_QUERIES: AtomicUsize = AtomicUsize::new(0);

/// Makes the next `count` identity queries answer `Unknown`. Tests only.
#[cfg(all(test, target_os = "linux"))]
pub(super) fn fail_next_identity_queries(count: usize) {
    UNREADABLE_QUERIES.store(count, Ordering::SeqCst);
}

/// Returns a process's start time, or why `/proc` could not give it.
///
/// A missing entry means the process is gone; any other failure means this
/// Computer cannot say, and the caller must neither signal it nor forget it.
#[cfg(target_os = "linux")]
pub(super) fn process_identity(pid: u32) -> Identity<u64> {
    #[cfg(test)]
    if let Some(remaining) = UNREADABLE_QUERIES.load(Ordering::SeqCst).checked_sub(1) {
        UNREADABLE_QUERIES.store(remaining, Ordering::SeqCst);
        return Identity::Unknown;
    }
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
