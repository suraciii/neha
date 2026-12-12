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
    ///
    /// `false` means the answer never reached the Space: the queue or its byte
    /// budget is full. A start's caller must then roll the session back, since
    /// the Space has no id for it and nothing else could stop it.
    fn answer(&self, frame: DeviceFrame) -> bool {
        let Ok(text) = serde_json::to_string(&frame) else {
            return false;
        };
        let size = text.len();
        if !within_byte_budget(&self.outbound_bytes, OUTBOUND_QUEUE_BYTES, size) {
            return false;
        }
        if self.answers.try_send((text, size)).is_ok() {
            return true;
        }
        release_bytes(&self.outbound_bytes, size);
        false
    }
}

/// One served process frame: its answer and the session a start created.
struct Served {
    /// The frame that answers the Space.
    answer: DeviceFrame,
    /// The session a successful start created, which must be rolled back when
    /// its answer never reaches the Space.
    started: Option<String>,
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
    let (bot, run) = match &frame {
        HostFrame::ProcessStart { bot, run, .. } => (bot.clone(), run.clone()),
        _ => (String::new(), String::new()),
    };
    tokio::spawn(async move {
        let mut stopped = context.stop.subscribe();
        let cancels = Arc::clone(&context.cancels);
        let running = serve(&context, frame);
        tokio::pin!(running);
        // A start that finished at the same instant a stop or a cancellation
        // arrived keeps its answer: it is the only thing that names the new
        // session, so the rollback below owns it instead of a dropped future
        // whose keeper never fired.
        let answer = tokio::select! {
            biased;
            answer = &mut running => Some(answer),
            _ = stopped.changed() => None,
            _ = cancels.wait_for(request_id) => None,
        };
        if let Some(served) = answer {
            let sent = context.answer(served.answer);
            if !sent && let Some(session) = served.started {
                // The Space never learned this session's id, so nothing else
                // could ever stop it.
                context.processes.discard(
                    ProcessOwner {
                        bot: &bot,
                        run: &run,
                    },
                    &session,
                );
            }
        }
    });
}

/// Serves one process frame and builds its answer.
async fn serve(context: &ProcessContext, frame: HostFrame) -> Served {
    let answer = match frame {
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
                return Served {
                    answer: DeviceFrame::Failed { id, message },
                    started: None,
                };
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
                Err(message) => {
                    return Served {
                        answer: DeviceFrame::Failed { id, message },
                        started: None,
                    };
                }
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
            let session = started.as_ref().ok().map(|reply| reply.session.clone());
            return Served {
                answer: session_answer(id, started),
                started: session,
            };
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
    };
    Served {
        answer,
        started: None,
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

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use tokio::sync::{mpsc, watch};

    use crate::local::{ProcessManager, ProcessOwner, ReadIsolation};
    use crate::{HostFrame, channel::AccessFrame};

    use super::{ProcessContext, spawn};
    use crate::daemon::test_support::config;

    /// A start whose answer cannot enter the outbound queue must roll its
    /// session back: the Space never learns the session id, so no later
    /// request could ever stop it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_whose_answer_is_lost_is_rolled_back() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        std::fs::create_dir_all(workspace.join(&bot)).unwrap();
        let marker = workspace.join("started");
        let processes = Arc::new(ProcessManager::new());
        // A full answer queue: the start's answer cannot enter it.
        let (answers, _receiver) = mpsc::channel(1);
        answers
            .try_send(("occupied".to_owned(), "occupied".len()))
            .unwrap();
        let (stop, _stop_receiver) = watch::channel(false);
        let context = ProcessContext {
            config: config(workspace.clone()),
            hidden: Vec::new(),
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            // A worker's runtime needs no machine probe: its container is the
            // fence, and this test is about the answer queue alone.
            runtimes: Arc::default(),
            worker: true,
            processes: Arc::clone(&processes),
            answers,
            outbound_bytes: Arc::new(AtomicUsize::new(0)),
            stop,
            cancels: Arc::new(super::super::channel::CancelTracker::default()),
        };
        spawn(
            context,
            HostFrame::ProcessStart {
                id: 1,
                bot: bot.clone(),
                run: "run-1".to_owned(),
                // The command proves it started before the answer could be
                // answered: it creates the marker, then keeps running.
                command: format!("touch '{}'; echo ready; sleep 30", marker.display()),
                pty: false,
                working_dir: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 200,
            },
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !marker.exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session started before its answer was lost"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let owner = ProcessOwner {
            bot: &bot,
            run: "run-1",
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let listed = processes.list(owner).await.sessions;
            if listed.is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "a start whose answer was lost kept its session: {listed:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        processes.shutdown();
    }
}
