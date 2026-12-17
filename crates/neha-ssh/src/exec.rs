//! One command over one SSH session.
//!
//! The channel is split so the output reader and the interrupt sender are
//! independent: a timeout sends `TERM`, waits two seconds, sends `KILL`, and
//! closes the channel, while a dropped future leaves the same cleanup to a
//! task so a stopped Run does not leave a remote command running. Every
//! cleanup step is bounded so a channel that stopped answering cannot hold
//! the caller or its connection slot.

use std::future::Future;
use std::time::Duration;

use neha::computer::{
    ActionResult, ActionStatus, ShellExit, ShellOutcome, ShellStream, ToolOutput, render_shell,
    shell_result,
};
use russh::client::Msg;
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Sig};

use super::pool::{SshLease, connection_failure_text};

/// How long a remote command gets between `TERM` and `KILL`.
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);
/// How long one channel cleanup step after a timeout may take.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// Awaits one channel cleanup step no longer than [`CLEANUP_TIMEOUT`].
async fn cleanup_step<F>(step: F)
where
    F: Future<Output = Result<(), russh::Error>>,
{
    #[cfg(test)]
    test_cleanup::hold().await;
    let _ = tokio::time::timeout(CLEANUP_TIMEOUT, step).await;
}

/// Evicts the action's connection when dropped.
///
/// A timed-out action creates one before it starts any cleanup await, so a
/// caller that cancels the action mid-cleanup still removes the failed
/// connection from the pool instead of leaving it cached for later actions.
struct EvictOnDrop<'a> {
    lease: &'a SshLease,
}

impl<'a> EvictOnDrop<'a> {
    fn new(lease: &'a SshLease) -> Self {
        Self { lease }
    }
}

impl Drop for EvictOnDrop<'_> {
    fn drop(&mut self) {
        self.lease.disconnect();
    }
}

/// Runs one command and collects its bounded output.
///
/// The command's bytes are sent on the channel's stdin, then the client sends
/// EOF at once so the remote shell never waits for input that will not come.
///
/// The time limit starts before the channel is opened, so a host that stalls
/// the channel, the `exec` request, or the stdin write cannot hold the action
/// past its deadline: every step and the output collection share one deadline.
pub(super) async fn run(
    lease: &SshLease,
    command: String,
    stdin: Vec<u8>,
    timeout: Duration,
) -> ActionResult {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut stdout = ShellStream::new();
    let mut stderr = ShellStream::new();
    let mut exit = None;

    let channel = match tokio::time::timeout_at(deadline, lease.connection().open_session()).await {
        Err(_) => {
            lease.disconnect();
            return timed_out(&stdout, &stderr, None, timeout);
        }
        Ok(Err(error)) => return ActionResult::failed(error.message().to_owned()),
        Ok(Ok(channel)) => channel,
    };
    let channel = match tokio::time::timeout_at(deadline, channel.exec(true, command)).await {
        Err(_) => {
            let _evict = EvictOnDrop::new(lease);
            cleanup_step(channel.close()).await;
            // The exec request never got an answer: whether the command
            // started is unknown, so do not report a clean timeout.
            return unknown("the remote command did not start before the time limit");
        }
        Ok(Err(error)) => {
            cleanup_step(channel.close()).await;
            let message = format!(
                "cannot start the remote command: {}",
                connection_failure_text(&error)
            );
            return if matches!(error, russh::Error::RequestDenied) {
                ActionResult::failed(message)
            } else {
                unknown(message)
            };
        }
        Ok(Ok(())) => channel,
    };
    let (read, write) = channel.split();
    let mut shell = RemoteShell {
        read,
        write: Some(write),
    };
    match tokio::time::timeout_at(deadline, shell.send_input(&stdin)).await {
        Err(_) => {
            let _evict = EvictOnDrop::new(lease);
            return stop(&mut shell, &mut stdout, &mut stderr, &mut exit, timeout).await;
        }
        Ok(Err(_)) => {
            shell.finish();
            return unknown("the SSH connection closed before the command could start");
        }
        Ok(Ok(())) => {}
    }
    loop {
        match tokio::time::timeout_at(deadline, shell.read()).await {
            Err(_) => {
                let _evict = EvictOnDrop::new(lease);
                return stop(&mut shell, &mut stdout, &mut stderr, &mut exit, timeout).await;
            }
            Ok(Some(message)) => {
                if collect(message, &mut stdout, &mut stderr, &mut exit) {
                    shell.finish();
                    break;
                }
            }
            Ok(None) => {
                shell.finish();
                break;
            }
        }
    }
    match exit {
        Some(exit) => {
            let outcome = ShellOutcome {
                exit,
                timed_out: false,
                stdout_lost: false,
                drain_lost: false,
            };
            let output = render_shell(&stdout, &stderr, &outcome, timeout);
            shell_result(output, &outcome)
        }
        None => unknown("the SSH connection closed before the command reported an exit"),
    }
}

/// Interrupts a command that ran out of time, drains its grace period, kills
/// it, and renders what it printed.
async fn stop(
    shell: &mut RemoteShell,
    stdout: &mut ShellStream,
    stderr: &mut ShellStream,
    exit: &mut Option<ShellExit>,
    timeout: Duration,
) -> ActionResult {
    shell.interrupt().await;
    let grace = tokio::time::Instant::now() + INTERRUPT_GRACE;
    while let Ok(Some(message)) = tokio::time::timeout_at(grace, shell.read()).await {
        if collect(message, stdout, stderr, exit) {
            break;
        }
    }
    shell.kill().await;

    timed_out(stdout, stderr, exit.take(), timeout)
}

/// Renders a command that ran past its deadline.
fn timed_out(
    stdout: &ShellStream,
    stderr: &ShellStream,
    exit: Option<ShellExit>,
    timeout: Duration,
) -> ActionResult {
    let outcome = ShellOutcome {
        exit: exit.unwrap_or(ShellExit::Missing),
        timed_out: true,
        stdout_lost: false,
        drain_lost: false,
    };
    let output = render_shell(stdout, stderr, &outcome, timeout);
    shell_result(output, &outcome)
}

/// Collects one channel message; returns whether the channel closed.
fn collect(
    message: ChannelMsg,
    stdout: &mut ShellStream,
    stderr: &mut ShellStream,
    exit: &mut Option<ShellExit>,
) -> bool {
    match message {
        ChannelMsg::Data { data } => stdout.push(&data),
        ChannelMsg::ExtendedData { data, ext: 1 } => stderr.push(&data),
        ChannelMsg::ExtendedData { .. } => {}
        ChannelMsg::ExitStatus { exit_status } => {
            *exit = Some(ShellExit::Code(exit_status as i32));
        }
        ChannelMsg::ExitSignal { signal_name, .. } => {
            *exit = Some(ShellExit::NamedSignal(signal_label(&signal_name)));
        }
        ChannelMsg::Close => return true,
        _ => {}
    }

    false
}

/// One command channel, split so it can read and be interrupted.
struct RemoteShell {
    read: ChannelReadHalf,
    write: Option<ChannelWriteHalf<Msg>>,
}

impl RemoteShell {
    async fn read(&mut self) -> Option<ChannelMsg> {
        self.read.wait().await
    }

    async fn send_input(&mut self, stdin: &[u8]) -> Result<(), russh::Error> {
        let Some(write) = self.write.as_ref() else {
            return Ok(());
        };
        if !stdin.is_empty() {
            write.data_bytes(stdin.to_vec()).await?;
        }
        write.eof().await
    }

    async fn interrupt(&mut self) {
        if let Some(write) = self.write.as_ref() {
            cleanup_step(write.signal(Sig::TERM)).await;
        }
    }

    async fn kill(&mut self) {
        let Some(write) = self.write.as_ref() else {
            return;
        };
        cleanup_step(write.signal(Sig::KILL)).await;
        // The write half stays in place until both steps finish: a cancelled
        // kill leaves it to `Drop`, which arranges the channel's cleanup.
        cleanup_step(write.close()).await;
        self.write = None;
    }

    /// Marks the channel closed, so dropping the value starts no cleanup.
    fn finish(&mut self) {
        self.write = None;
    }
}

impl Drop for RemoteShell {
    fn drop(&mut self) {
        let Some(write) = self.write.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            cleanup_step(write.signal(Sig::TERM)).await;
            tokio::time::sleep(INTERRUPT_GRACE).await;
            cleanup_step(write.signal(Sig::KILL)).await;
            cleanup_step(write.close()).await;
        });
    }
}

/// Names one signal as OpenSSH spells it.
fn signal_label(signal: &Sig) -> String {
    let name = match signal {
        Sig::ABRT => "ABRT",
        Sig::ALRM => "ALRM",
        Sig::FPE => "FPE",
        Sig::HUP => "HUP",
        Sig::ILL => "ILL",
        Sig::INT => "INT",
        Sig::KILL => "KILL",
        Sig::PIPE => "PIPE",
        Sig::QUIT => "QUIT",
        Sig::SEGV => "SEGV",
        Sig::TERM => "TERM",
        Sig::USR1 => "USR1",
        Sig::Custom(name) => name.as_str(),
    };
    format!("SIG{name}")
}

/// Builds the result of an action whose outcome never came back.
fn unknown(message: impl Into<String>) -> ActionResult {
    let message = message.into();
    ActionResult {
        status: ActionStatus::Unknown,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
    }
}

/// Drives one channel's kill cleanup for a test that cancels it midway, so
/// the test can observe what dropping the shell still arranges.
#[cfg(test)]
pub(crate) async fn kill_channel_for_test(channel: russh::Channel<Msg>) {
    let (read, write) = channel.split();
    let mut shell = RemoteShell {
        read,
        write: Some(write),
    };
    shell.kill().await;
}

/// Test support for holding a scoped task's channel cleanup steps.
#[cfg(test)]
pub(crate) mod test_cleanup {
    use std::future::Future;
    use std::sync::Arc;

    use tokio::sync::Notify;

    tokio::task_local! {
        static CLEANUP_STALL: CleanupStall;
    }

    /// A one-way gate that holds every cleanup step of the task it is scoped
    /// to until the test opens it.
    ///
    /// The gate is task-scoped, so other tests' cleanup runs normally, and a
    /// cancelled task's `Drop`-spawned cleanup (which runs in a new task) is
    /// not held: a test can observe the cleanup it arranges.
    #[derive(Clone)]
    pub(crate) struct CleanupStall {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }

    impl CleanupStall {
        /// A gate that holds cleanup steps until released.
        pub(crate) fn new() -> Self {
            Self {
                entered: Arc::new(Notify::new()),
                release: Arc::new(Notify::new()),
            }
        }

        /// Runs `future` with every cleanup step of this task held.
        pub(crate) async fn scope<F: Future>(self, future: F) -> F::Output {
            CLEANUP_STALL.scope(self, future).await
        }

        /// Waits until a scoped cleanup step reached the gate.
        pub(crate) async fn wait_entered(&self) {
            self.entered.notified().await;
        }

        /// Lets a held cleanup step proceed.
        pub(crate) fn release(&self) {
            self.release.notify_one();
        }

        async fn hold(&self) {
            self.entered.notify_one();
            self.release.notified().await;
        }
    }

    /// Holds one cleanup step when the current task is scoped at a gate.
    pub(super) async fn hold() {
        let Ok(stall) = CLEANUP_STALL.try_with(Clone::clone) else {
            return;
        };
        stall.hold().await;
    }
}

#[cfg(test)]
mod tests {
    use std::future;
    use std::time::Duration;

    use super::{CLEANUP_TIMEOUT, cleanup_step};

    #[tokio::test(start_paused = true)]
    async fn a_cleanup_step_that_never_answers_is_cut_off() {
        let started = tokio::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(10),
            cleanup_step(future::pending::<Result<(), russh::Error>>()),
        )
        .await
        .expect("a cleanup step is bounded");

        assert!(
            started.elapsed() >= CLEANUP_TIMEOUT,
            "the step was not answered before its timeout: {:?}",
            started.elapsed()
        );
    }
}
