//! One command over one SSH session.
//!
//! The channel is split so the output reader and the interrupt sender are
//! independent: a timeout sends `TERM`, waits two seconds, sends `KILL`, and
//! closes the channel, while a dropped future leaves the same cleanup to a
//! task so a stopped Run does not leave a remote command running.

use std::time::Duration;

use neha_computer::output::{ShellExit, ShellOutcome, ShellStream, render_shell, shell_result};
use neha_computer::{ActionResult, ActionStatus, ToolOutput};
use russh::client::Msg;
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Sig};

use super::pool::Connection;

/// How long a remote command gets between `TERM` and `KILL`.
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

/// Runs one command and collects its bounded output.
///
/// The command's bytes are sent on the channel's stdin, then the client sends
/// EOF at once so the remote shell never waits for input that will not come.
pub(super) async fn run(
    connection: &Connection,
    command: String,
    stdin: Vec<u8>,
    timeout: Duration,
) -> ActionResult {
    let channel = match connection.open_session().await {
        Ok(channel) => channel,
        Err(error) => return ActionResult::failed(error.message().to_owned()),
    };
    if let Err(error) = channel.exec(true, command).await {
        let _ = channel.close().await;
        return ActionResult::failed(format!("cannot start the remote command: {error}"));
    }
    let (read, write) = channel.split();
    let mut shell = RemoteShell {
        read,
        write: Some(write),
    };
    if let Err(error) = shell.send_input(&stdin).await {
        shell.finish();
        return unknown(format!(
            "the SSH connection closed before the command could start: {error}"
        ));
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let mut stdout = ShellStream::new();
    let mut stderr = ShellStream::new();
    let mut exit = None;
    let mut timed_out = false;
    loop {
        match tokio::time::timeout_at(deadline, shell.read()).await {
            Err(_) => {
                timed_out = true;
                break;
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
    if timed_out {
        shell.interrupt().await;
        let grace = tokio::time::Instant::now() + INTERRUPT_GRACE;
        while let Ok(Some(message)) = tokio::time::timeout_at(grace, shell.read()).await {
            if collect(message, &mut stdout, &mut stderr, &mut exit) {
                break;
            }
        }
        shell.kill().await;
        let outcome = ShellOutcome {
            exit: exit.unwrap_or(ShellExit::Missing),
            timed_out: true,
            stdout_lost: false,
            drain_lost: false,
        };
        let output = render_shell(&stdout, &stderr, &outcome, timeout);
        return shell_result(output, &outcome);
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
            let _ = write.signal(Sig::TERM).await;
        }
    }

    async fn kill(&mut self) {
        if let Some(write) = self.write.take() {
            let _ = write.signal(Sig::KILL).await;
            let _ = write.close().await;
        }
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
            let _ = write.signal(Sig::TERM).await;
            tokio::time::sleep(INTERRUPT_GRACE).await;
            let _ = write.signal(Sig::KILL).await;
            let _ = write.close().await;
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
