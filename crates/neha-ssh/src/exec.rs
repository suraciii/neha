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

use super::pool::{SshEvictor, SshLease, connection_failure_text};

/// How long a remote command gets between `TERM` and `KILL`.
pub(super) const DEFAULT_INTERRUPT_GRACE: Duration = Duration::from_secs(2);
/// How long one channel cleanup step after a timeout may take.
pub(super) const DEFAULT_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// Timeout bounds for stopping and cleaning up an SSH command channel.
#[derive(Clone, Copy, Debug)]
pub(super) struct ExecTimeouts {
    pub(super) interrupt_grace: Duration,
    pub(super) cleanup_timeout: Duration,
}

impl Default for ExecTimeouts {
    fn default() -> Self {
        Self {
            interrupt_grace: DEFAULT_INTERRUPT_GRACE,
            cleanup_timeout: DEFAULT_CLEANUP_TIMEOUT,
        }
    }
}

/// Awaits one channel cleanup step no longer than `timeout`.
///
/// Returns whether the step finished successfully within its bound; a step
/// that timed out or reported a transport error says the connection did not
/// stay healthy through cleanup.
async fn cleanup_step<F>(timeout: Duration, step: F) -> bool
where
    F: Future<Output = Result<(), russh::Error>>,
{
    #[cfg(test)]
    test_cleanup::hold().await;
    matches!(tokio::time::timeout(timeout, step).await, Ok(Ok(())))
}

/// Evicts the action's connection on drop while armed, for failures before a
/// shell channel exists (open/exec/stdin failure).
///
/// Once a shell exists, timeout cleanup hands eviction to the shell instead:
/// the same detached cleanup task that sends `TERM`, waits the grace period,
/// sends `KILL`, and closes the channel owns the eviction, so disconnecting
/// can never race ahead of the signals. A clean timeout cleanup disarms both
/// and keeps the shared connection for its sibling channels.
struct EvictOnDrop<'a> {
    lease: &'a SshLease,
    armed: bool,
}

impl<'a> EvictOnDrop<'a> {
    fn disarmed(lease: &'a SshLease) -> Self {
        Self {
            lease,
            armed: false,
        }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for EvictOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.lease.disconnect();
        }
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
    deadline: tokio::time::Instant,
    exec_timeouts: ExecTimeouts,
) -> ActionResult {
    // Declared before the shell so the shell drops first on cancellation.
    let mut evict = EvictOnDrop::disarmed(lease);
    let mut stdout = ShellStream::new();
    let mut stderr = ShellStream::new();
    let mut exit = None;

    let channel = match tokio::time::timeout_at(deadline, lease.connection().open_session()).await {
        Err(_) => {
            evict.arm();
            return timed_out(&stdout, &stderr, None, timeout);
        }
        Ok(Err(error)) => {
            if lease.connection().is_closed() {
                evict.arm();
            }
            return ActionResult::failed(error.message().to_owned());
        }
        Ok(Ok(channel)) => channel,
    };
    let channel = match tokio::time::timeout_at(deadline, channel.exec(true, command)).await {
        Err(_) => {
            evict.arm();
            cleanup_step(exec_timeouts.cleanup_timeout, channel.close()).await;
            // The exec request never got an answer: whether the command
            // started is unknown, so do not report a clean timeout.
            return unknown("the remote command did not start before the time limit");
        }
        Ok(Err(error)) => {
            if !matches!(error, russh::Error::RequestDenied) {
                evict.arm();
            }
            cleanup_step(exec_timeouts.cleanup_timeout, channel.close()).await;
            let message = format!(
                "cannot start the remote command: {}",
                connection_failure_text(&error)
            );
            if matches!(error, russh::Error::RequestDenied) {
                return ActionResult::failed(message);
            }
            return unknown(message);
        }
        Ok(Ok(())) => channel,
    };
    let (read, write) = channel.split();
    let mut shell = RemoteShell {
        read,
        write: Some(write),
        evictor: None,
        timeouts: exec_timeouts,
    };
    let outcome = tokio::time::timeout_at(
        deadline,
        shell.send_input_while_reading(&stdin, &mut stdout, &mut stderr, &mut exit),
    )
    .await;
    match outcome {
        Err(_) => {
            evict.disarm();
            shell.arm_eviction(lease);
            return stop_and_render(&mut shell, &mut stdout, &mut stderr, &mut exit, timeout).await;
        }
        Ok(InputOutcome::InputFailed) => {
            shell.finish();
            evict.arm();
            return unknown("the SSH connection closed before the command could start");
        }
        Ok(InputOutcome::Closed) => shell.finish(),
        Ok(InputOutcome::ReadEnded) => {
            if exit.is_none() {
                evict.arm();
            }
            shell.finish();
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

/// Stops a timed-out command and disarms eviction when cleanup stayed clean.
async fn stop_and_render(
    shell: &mut RemoteShell,
    stdout: &mut ShellStream,
    stderr: &mut ShellStream,
    exit: &mut Option<ShellExit>,
    timeout: Duration,
) -> ActionResult {
    stop(shell, stdout, stderr, exit, timeout).await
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
    let term_sent = shell.interrupt().await;
    let grace = tokio::time::Instant::now() + shell.timeouts.interrupt_grace;
    let mut closed = false;
    while let Ok(Some(message)) = tokio::time::timeout_at(grace, shell.read()).await {
        if collect(message, stdout, stderr, exit) {
            closed = true;
            break;
        }
    }
    let clean = if closed {
        // The remote side already closed the channel; do not spawn a redundant
        // detached signal task if `TERM` failed and we still need to evict.
        shell.clear_write();
        term_sent
    } else {
        let killed = shell.kill().await;
        let closed_after_kill = if killed {
            drain_until_closed(shell, stdout, stderr, exit).await
        } else {
            false
        };
        term_sent && killed && closed_after_kill
    };
    if clean {
        shell.finish();
    }
    timed_out(stdout, stderr, exit.take(), timeout)
}

/// Waits for the channel to close after `KILL`, collecting what it still sent.
async fn drain_until_closed(
    shell: &mut RemoteShell,
    stdout: &mut ShellStream,
    stderr: &mut ShellStream,
    exit: &mut Option<ShellExit>,
) -> bool {
    let deadline = tokio::time::Instant::now() + shell.timeouts.cleanup_timeout;
    loop {
        match tokio::time::timeout_at(deadline, shell.read()).await {
            Ok(Some(message)) => {
                if collect(message, stdout, stderr, exit) {
                    return true;
                }
            }
            Ok(None) | Err(_) => return false,
        }
    }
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

/// How the concurrent stdin write and channel read ended.
enum InputOutcome {
    /// The remote side closed the channel.
    Closed,
    /// The read half ended without a channel close.
    ReadEnded,
    /// Writing stdin failed because the connection or channel ended.
    InputFailed,
}

/// One command channel, split so it can read and be interrupted.
struct RemoteShell {
    read: ChannelReadHalf,
    write: Option<ChannelWriteHalf<Msg>>,
    /// Owned eviction handed to the cleanup path after a timeout. It runs on
    /// drop only after the channel's TERM/grace/KILL/close sequence, so a
    /// cancellation cannot disconnect the transport before the remote command
    /// received its signals.
    evictor: Option<SshEvictor>,
    timeouts: ExecTimeouts,
}

impl RemoteShell {
    async fn read(&mut self) -> Option<ChannelMsg> {
        self.read.wait().await
    }

    /// Writes stdin while reading channel messages, so a peer that fills our
    /// receive window with output while it consumes stdin cannot deadlock the
    /// channel: russh refills the window only as the channel is read.
    async fn send_input_while_reading(
        &mut self,
        stdin: &[u8],
        stdout: &mut ShellStream,
        stderr: &mut ShellStream,
        exit: &mut Option<ShellExit>,
    ) -> InputOutcome {
        let Self { read, write, .. } = self;
        let write = write.as_ref();
        let mut input = std::pin::pin!(async move {
            let Some(write) = write else {
                return Ok(());
            };
            if !stdin.is_empty() {
                write.data_bytes(stdin.to_vec()).await?;
            }
            write.eof().await
        });
        let mut input_done = false;
        loop {
            if input_done {
                match read.wait().await {
                    Some(message) => {
                        if collect(message, stdout, stderr, exit) {
                            return InputOutcome::Closed;
                        }
                    }
                    None => return InputOutcome::ReadEnded,
                }
            } else {
                tokio::select! {
                    result = &mut input => match result {
                        Ok(()) => input_done = true,
                        Err(_) => return InputOutcome::InputFailed,
                    },
                    message = read.wait() => match message {
                        Some(message) => {
                            if collect(message, stdout, stderr, exit) {
                                return InputOutcome::Closed;
                            }
                        }
                        None => return InputOutcome::ReadEnded,
                    },
                }
            }
        }
    }

    async fn interrupt(&mut self) -> bool {
        match self.write.as_ref() {
            Some(write) => {
                cleanup_step(self.timeouts.cleanup_timeout, write.signal(Sig::TERM)).await
            }
            None => false,
        }
    }

    async fn kill(&mut self) -> bool {
        let Some(write) = self.write.as_ref() else {
            return false;
        };
        let signalled = cleanup_step(self.timeouts.cleanup_timeout, write.signal(Sig::KILL)).await;
        // The write half stays in place until both steps finish: a cancelled
        // kill leaves it to `Drop`, which arranges the channel's cleanup.
        let closed = cleanup_step(self.timeouts.cleanup_timeout, write.close()).await;
        self.write = None;
        signalled && closed
    }

    /// Drops the channel write half when the channel is already closed, leaving
    /// any armed connection eviction intact.
    fn clear_write(&mut self) {
        self.write = None;
    }

    /// Marks the channel closed, so dropping the value starts no cleanup.
    fn finish(&mut self) {
        self.write = None;
        self.evictor = None;
    }

    /// Records that this shell's connection must be evicted after any
    /// remaining channel cleanup finishes.
    fn arm_eviction(&mut self, lease: &SshLease) {
        self.evictor = Some(lease.evictor());
    }
}

impl Drop for RemoteShell {
    fn drop(&mut self) {
        let evictor = self.evictor.take();
        let Some(write) = self.write.take() else {
            if let Some(evictor) = evictor {
                evictor.disconnect();
            }
            return;
        };
        // Evict the doomed connection from the pool synchronously before
        // spawning cleanup so no later action can acquire it while `TERM`,
        // grace, and `KILL` run, and keep the transport open until the last
        // concurrent detached cleanup on this connection finishes.
        let disconnect_after = evictor.map(|evictor| evictor.begin_deferred_disconnect());
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            drop(disconnect_after);
            return;
        };
        let timeouts = self.timeouts;
        runtime.spawn(async move {
            let _disconnect = disconnect_after;
            cleanup_step(timeouts.cleanup_timeout, write.signal(Sig::TERM)).await;
            tokio::time::sleep(timeouts.interrupt_grace).await;
            cleanup_step(timeouts.cleanup_timeout, write.signal(Sig::KILL)).await;
            cleanup_step(timeouts.cleanup_timeout, write.close()).await;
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
        usage: Box::new(neha::usage::Usage::default()),
    }
}

/// Drives one channel's kill cleanup for a test that cancels it midway, so
/// the test can observe what dropping the shell still arranges.
#[cfg(test)]
pub(crate) async fn kill_channel_for_test(
    channel: russh::Channel<Msg>,
    interrupt_grace: Duration,
    cleanup_timeout: Duration,
) {
    let (read, write) = channel.split();
    let mut shell = RemoteShell {
        read,
        write: Some(write),
        evictor: None,
        timeouts: ExecTimeouts {
            interrupt_grace,
            cleanup_timeout,
        },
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

    use super::{DEFAULT_CLEANUP_TIMEOUT, cleanup_step};

    #[tokio::test(start_paused = true)]
    async fn a_cleanup_step_that_never_answers_is_cut_off() {
        let started = tokio::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(10),
            cleanup_step(
                DEFAULT_CLEANUP_TIMEOUT,
                future::pending::<Result<(), russh::Error>>(),
            ),
        )
        .await
        .expect("a cleanup step is bounded");

        assert!(
            started.elapsed() >= DEFAULT_CLEANUP_TIMEOUT,
            "the step was not answered before its timeout: {:?}",
            started.elapsed()
        );
    }
}
