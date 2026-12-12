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
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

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
    /// Every task this channel spawned for a process frame.
    pub(super) tasks: Arc<ProcessTasks>,
}

/// The process-frame tasks one channel still owns.
///
/// The tasks are not detached: a channel end aborts and joins them, so a
/// start that is still waiting for its first output cannot outlive the channel
/// it answers for. The set keeps only unfinished tasks, so a long-lived
/// channel does not grow it without bound.
#[derive(Default)]
pub(super) struct ProcessTasks {
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl ProcessTasks {
    /// Adds one task to the set, dropping the handles that already finished.
    fn track(&self, handle: JoinHandle<()>) {
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        handles.retain(|handle| !handle.is_finished());
        handles.push(handle);
    }

    /// Aborts and joins every task still running.
    pub(super) async fn abort_and_join(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut handles = self
                .handles
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *handles)
        };
        for handle in handles {
            handle.abort();
            let _ = handle.await;
        }
    }

    /// Waits for every task the set holds to finish.
    ///
    /// Only a test uses this: production teardown aborts the tasks instead of
    /// waiting for a read that may sit out its thirty-second bound.
    #[cfg(test)]
    pub(super) async fn join_all(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut handles = self
                .handles
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *handles)
        };
        for handle in handles {
            let _ = handle.await;
        }
    }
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
    let tasks = Arc::clone(&context.tasks);
    let task = tokio::spawn(async move {
        // Subscribe before any work: a stop or disconnect that already
        // happened must be seen here, and one that lands while the start waits
        // wakes this task.
        let mut stopped = context.stop.subscribe();
        let cancels = Arc::clone(&context.cancels);
        if *stopped.borrow() || cancels.is_cancelled(request_id) || context.processes.is_closed() {
            return;
        }
        let running = serve(&context, frame);
        tokio::pin!(running);
        // A stop or a cancellation already arrived outranks a start that is
        // finishing: those branches are polled first, and the manager's
        // commit and answer checks are the last word either way.
        let answer = tokio::select! {
            biased;
            _ = stopped.changed() => None,
            _ = cancels.wait_for(request_id) => None,
            answer = &mut running => Some(answer),
        };
        let Some(served) = answer else {
            return;
        };
        let owner = ProcessOwner {
            bot: &bot,
            run: &run,
        };
        if let Some(session) = &served.started
            && !context.processes.may_answer(owner, session)
        {
            // The Run ended or the channel closed after the start committed:
            // the answer must not name a session nobody can reach.
            context.processes.discard(owner, session);
            return;
        }
        if !context.answer(served.answer)
            && let Some(session) = served.started
        {
            // The Space never learned this session's id, so nothing else could
            // ever stop it.
            context.processes.discard(owner, &session);
        }
    });
    tasks.track(task);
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
            // Reserve the slot before any work, so a Run's end, a Cancel,
            // or a channel stop that lands while the runtime is built sees
            // this start and can refuse it. The ticket kills whatever the
            // start made if this task ends without committing.
            let ticket = match context.processes.reserve_start(&bot, &run) {
                Ok(ticket) => ticket,
                Err(message) => {
                    return Served {
                        answer: DeviceFrame::Failed { id, message },
                        started: None,
                    };
                }
            };
            if *context.stop.borrow()
                || context.cancels.is_cancelled(Some(id))
                || context.processes.is_closed()
                || ticket.is_cancelled()
            {
                return Served {
                    answer: DeviceFrame::Failed {
                        id,
                        message: "the channel stopped before the session started".to_owned(),
                    },
                    started: None,
                };
            }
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
                    ticket,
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
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use tokio::sync::{mpsc, watch};

    use crate::local::{ProcessManager, ProcessOwner, ReadIsolation};
    use crate::{HostFrame, channel::AccessFrame};

    use super::{ProcessContext, ProcessTasks, spawn};
    use crate::daemon::test_support::config;

    /// Builds one channel's process context over an empty workspace.
    fn context(
        workspace: &Path,
        bot: &str,
        processes: &Arc<ProcessManager>,
        answers: mpsc::Sender<(String, usize)>,
        stop: watch::Sender<bool>,
        tasks: &Arc<ProcessTasks>,
    ) -> ProcessContext {
        std::fs::create_dir_all(workspace.join(bot)).unwrap();
        ProcessContext {
            config: config(workspace.to_path_buf()),
            hidden: Vec::new(),
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            // A worker's runtime needs no machine probe: its container is the
            // fence, and these tests are about the start transaction.
            runtimes: Arc::default(),
            worker: true,
            processes: Arc::clone(processes),
            answers,
            outbound_bytes: Arc::new(AtomicUsize::new(0)),
            stop,
            cancels: Arc::new(super::super::channel::CancelTracker::default()),
            tasks: Arc::clone(tasks),
        }
    }

    /// Sends one start that writes its pid and produces no output, so it is
    /// still waiting for its first output when the test cancels it.
    fn waiting_start(bot: &str, run: &str, pid_file: &Path, wait_ms: u64) -> HostFrame {
        HostFrame::ProcessStart {
            id: 1,
            bot: bot.to_owned(),
            run: run.to_owned(),
            command: format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
            pty: false,
            working_dir: None,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms,
        }
    }

    async fn wait_for_file(path: &Path) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !path.exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session started before its answer was awaited"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn pid_of(path: &Path) -> u32 {
        std::fs::read_to_string(path)
            .expect("the session named its pid")
            .trim()
            .parse()
            .expect("a process id")
    }

    /// The start's process and its record must be gone once the frame task
    /// ends; the test waits for that task instead of shutting the manager down
    /// over a leaked session.
    async fn assert_rolled_back(processes: &ProcessManager, owner: ProcessOwner<'_>, pid: u32) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !processes.list(owner).await.sessions.is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the cancelled start kept a session record"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the cancelled start kept its process tree"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A Run that ends while its start waits for the first output cancels the
    /// record and kills the process the Space never learned an id for.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_run_during_the_first_output_wait_leaves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let pid_file = workspace.join("pid");
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut outgoing) = mpsc::channel(16);
        let (stop, _stop_receiver) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        spawn(
            context(
                &workspace,
                &bot,
                &processes,
                answers.clone(),
                stop.clone(),
                &tasks,
            ),
            waiting_start(&bot, "run-1", &pid_file, 2_000),
        );
        wait_for_file(&pid_file).await;
        let pid = pid_of(&pid_file);
        // The Run ends while the start still awaits its first output.
        spawn(
            context(&workspace, &bot, &processes, answers, stop, &tasks),
            HostFrame::ProcessStopRun {
                bot: bot.clone(),
                run: "run-1".to_owned(),
            },
        );
        tasks.join_all().await;
        let owner = ProcessOwner {
            bot: &bot,
            run: "run-1",
        };
        assert_rolled_back(&processes, owner, pid).await;
        while let Ok((text, _)) = outgoing.try_recv() {
            assert!(
                !text.contains("\"session\""),
                "the cancelled start answered with a session: {text}"
            );
        }
    }

    /// A Cancel that arrives while the start waits for its first output drops
    /// the start future; its ticket kills the process and the record.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_during_the_first_output_wait_leaves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let pid_file = workspace.join("pid");
        let processes = Arc::new(ProcessManager::new());
        let (answers, _outgoing) = mpsc::channel(16);
        let (stop, _stop_receiver) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        let cancels = Arc::new(super::super::channel::CancelTracker::default());
        let mut start_context =
            context(&workspace, &bot, &processes, answers, stop.clone(), &tasks);
        start_context.cancels = Arc::clone(&cancels);
        spawn(
            start_context,
            waiting_start(&bot, "run-1", &pid_file, 2_000),
        );
        wait_for_file(&pid_file).await;
        let pid = pid_of(&pid_file);
        cancels.cancel(1);
        tasks.join_all().await;
        let owner = ProcessOwner {
            bot: &bot,
            run: "run-1",
        };
        assert_rolled_back(&processes, owner, pid).await;
    }

    /// A channel that stops while the start waits for its first output ends it
    /// the same way: the record and the process tree are gone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_disconnect_during_the_first_output_wait_leaves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let pid_file = workspace.join("pid");
        let processes = Arc::new(ProcessManager::new());
        let (answers, _outgoing) = mpsc::channel(16);
        let (stop, _stop_receiver) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        spawn(
            context(&workspace, &bot, &processes, answers, stop.clone(), &tasks),
            waiting_start(&bot, "run-1", &pid_file, 2_000),
        );
        wait_for_file(&pid_file).await;
        let pid = pid_of(&pid_file);
        let _ = stop.send(true);
        tasks.join_all().await;
        let owner = ProcessOwner {
            bot: &bot,
            run: "run-1",
        };
        assert_rolled_back(&processes, owner, pid).await;
    }

    /// A start whose answer cannot enter the outbound queue must roll its
    /// session back: the Space never learns the session id, so no later
    /// request could ever stop it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_whose_answer_is_lost_is_rolled_back() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let pid_file: PathBuf = workspace.join("pid");
        let processes = Arc::new(ProcessManager::new());
        // A full answer queue: the start's answer cannot enter it.
        let (answers, _receiver) = mpsc::channel(1);
        answers
            .try_send(("occupied".to_owned(), "occupied".len()))
            .unwrap();
        let (stop, _stop_receiver) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        spawn(
            context(&workspace, &bot, &processes, answers, stop, &tasks),
            HostFrame::ProcessStart {
                id: 1,
                bot: bot.clone(),
                run: "run-1".to_owned(),
                // The command proves it started, then keeps running.
                command: format!(
                    "echo $$ > '{}'; echo ready; exec sleep 30",
                    pid_file.display()
                ),
                pty: false,
                working_dir: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 200,
            },
        );
        wait_for_file(&pid_file).await;
        let pid = pid_of(&pid_file);
        // Wait for the frame task itself: the rollback happens before it ends,
        // so no trailing shutdown can hide a leaked session.
        tasks.join_all().await;
        let owner = ProcessOwner {
            bot: &bot,
            run: "run-1",
        };
        assert_rolled_back(&processes, owner, pid).await;
    }
}
