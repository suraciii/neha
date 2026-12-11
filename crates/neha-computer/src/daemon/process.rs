//! Managed process frames, served beside the channel reader.
//!
//! A `process_read` may wait thirty seconds for output. Running it where every
//! other frame runs would hold a `shell` or a file read on the same machine
//! behind it, so the reader spawns one task per process frame — the same shape
//! a screen open uses. Each task answers through the channel's own answer queue
//! and stops with the channel.
//!
//! A cancelled start must not leave a session nobody can name: the manager
//! kills the session it just made when its start future is dropped.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::local::{
    ProcessCursors, ProcessManager, ProcessOwner, ProcessStartRequest, ReadIsolation,
};
use crate::resident::{Runtimes, bot_runtime};
use crate::{ActionStatus, DeviceFrame, HostFrame, ToolOutput};

use super::Config;
use super::channel::{CancelTracker, OUTBOUND_QUEUE_BYTES, release_bytes, within_byte_budget};

/// Everything one spawned process task needs from its channel.
pub(super) struct ProcessContext {
    pub(super) config: Config,
    pub(super) hidden: Vec<PathBuf>,
    pub(super) denied: Vec<PathBuf>,
    pub(super) isolation: ReadIsolation,
    pub(super) runtimes: Runtimes,
    pub(super) worker: bool,
    pub(super) processes: Arc<ProcessManager>,
    pub(super) answers: mpsc::Sender<(String, usize)>,
    pub(super) outbound_bytes: Arc<AtomicUsize>,
    pub(super) stop: watch::Sender<bool>,
    pub(super) cancels: Arc<CancelTracker>,
}

impl ProcessContext {
    /// Queues one answer without blocking the task that made it.
    fn answer(&self, frame: DeviceFrame) {
        let Ok(text) = serde_json::to_string(&frame) else {
            return;
        };
        let size = text.len();
        if within_byte_budget(&self.outbound_bytes, OUTBOUND_QUEUE_BYTES, size)
            && self.answers.try_send((text, size)).is_err()
        {
            release_bytes(&self.outbound_bytes, size);
        }
    }
}

/// Serves one process frame on its own task.
pub(super) fn spawn(context: ProcessContext, frame: HostFrame) {
    // A Run's end is a notice, not a request: there is nothing to answer, and
    // ending the sessions must not wait for their exits.
    if let HostFrame::ProcessStopRun { bot, run } = &frame {
        context.processes.cancel_run(ProcessOwner { bot, run });
        return;
    }
    let request_id = frame.request_id();
    tokio::spawn(async move {
        let mut stopped = context.stop.subscribe();
        let cancels = Arc::clone(&context.cancels);
        let running = serve(&context, frame);
        tokio::pin!(running);
        let answer = tokio::select! {
            biased;
            _ = stopped.changed() => None,
            _ = cancels.wait_for(request_id) => None,
            answer = &mut running => Some(answer),
        };
        if let Some(answer) = answer {
            context.answer(answer);
        }
    });
}

/// Serves one process frame and builds its answer.
async fn serve(context: &ProcessContext, frame: HostFrame) -> DeviceFrame {
    match frame {
        HostFrame::ProcessStart {
            id,
            bot,
            run,
            command,
            pty,
            working_dir,
            access,
            env,
            secret_files,
            wait_ms,
        } => {
            // A start opens the same fence an action does, so a Local Windows
            // Computer reconciles the same access-control entries before its
            // runtime exists.
            if let Err(message) = super::channel::admit_access_grants(
                &context.config.workspace,
                &bot,
                &access,
                context.worker,
            ) {
                return DeviceFrame::Failed { id, message };
            }
            let runtime = match bot_runtime(
                &context.config.workspace,
                &context.hidden,
                &context.denied,
                &context.isolation,
                &context.runtimes,
                &bot,
                &access,
                working_dir.as_deref(),
                context.worker,
            ) {
                Ok(runtime) => runtime,
                Err(message) => return DeviceFrame::Failed { id, message },
            };
            let started = context
                .processes
                .start(
                    &runtime,
                    ProcessStartRequest {
                        bot: &bot,
                        run: &run,
                        command: &command,
                        pty,
                        wait: Duration::from_millis(wait_ms),
                        env: &env,
                        secret_files: &secret_files,
                    },
                )
                .await;
            session_answer(id, started)
        }
        HostFrame::ProcessRead {
            id,
            bot,
            run,
            session,
            stdout_cursor,
            stderr_cursor,
            wait_ms,
        } => {
            let owner = ProcessOwner {
                bot: &bot,
                run: &run,
            };
            let read = context
                .processes
                .read(
                    owner,
                    &session,
                    ProcessCursors {
                        stdout: stdout_cursor,
                        stderr: stderr_cursor,
                    },
                    Duration::from_millis(wait_ms),
                )
                .await;
            session_answer(id, read)
        }
        HostFrame::ProcessWrite {
            id,
            bot,
            run,
            session,
            input,
            signal,
        } => {
            let owner = ProcessOwner {
                bot: &bot,
                run: &run,
            };
            let written = context
                .processes
                .write(owner, &session, input.as_deref(), signal)
                .await;
            session_answer(id, written)
        }
        HostFrame::ProcessStop {
            id,
            bot,
            run,
            session,
            stdout_cursor,
            stderr_cursor,
        } => {
            let owner = ProcessOwner {
                bot: &bot,
                run: &run,
            };
            let stopped = context
                .processes
                .stop(
                    owner,
                    &session,
                    ProcessCursors {
                        stdout: stdout_cursor,
                        stderr: stderr_cursor,
                    },
                )
                .await;
            session_answer(id, stopped)
        }
        HostFrame::ProcessList { id, bot, run } => {
            let owner = ProcessOwner {
                bot: &bot,
                run: &run,
            };
            let listed = context.processes.list(owner).await;
            match serde_json::to_string(&listed) {
                Ok(text) => DeviceFrame::Result {
                    id,
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full(text),
                    picture: None,
                },
                Err(error) => DeviceFrame::Failed {
                    id,
                    message: format!("cannot describe the sessions: {error}"),
                },
            }
        }
        // A stop-run notice is answered where the frame arrives, and no other
        // frame reaches this task.
        HostFrame::ProcessStopRun { .. } => DeviceFrame::Pong,
        other => DeviceFrame::Failed {
            id: other.request_id().unwrap_or_default(),
            message: "a non-process frame reached the process task".to_owned(),
        },
    }
}

/// Turns one session answer into the result frame the Space reads.
fn session_answer(id: u64, result: Result<crate::ProcessReply, String>) -> DeviceFrame {
    match result {
        Ok(reply) => match serde_json::to_string(&reply) {
            Ok(text) => DeviceFrame::Result {
                id,
                status: ActionStatus::Succeeded,
                output: ToolOutput::full(text),
                picture: None,
            },
            Err(error) => DeviceFrame::Failed {
                id,
                message: format!("cannot describe the session: {error}"),
            },
        },
        Err(message) => DeviceFrame::Failed { id, message },
    }
}
