//! Managed process frames, served beside the channel reader.
//!
//! A `process_read` may wait up to five minutes for output or exit. Running it where every
//! other frame runs would hold a `shell` or a file read on the same machine
//! behind it, so the reader spawns one task per process frame — the same shape
//! a screen open uses. Each task answers through the channel's own answer queue
//! and stops with the channel.
//!
//! A cancelled start must not leave a session nobody can name: the manager
//! kills the session it just made when its start future is dropped, and the
//! reader reserves each start where it receives the frame, so a `StopRun` or
//! a `Cancel` it serves next finds the start in the registry.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

use crate::resident::{Runtimes, bot_runtime};
use crate::{ActionStatus, DeviceFrame, HostFrame, ToolOutput};
use neha_computer::local::{
    ProcessCursors, ProcessManager, ProcessOwner, ProcessStartRequest, SessionOwner, StartTicket,
    WatchRequest, WatchUpdate,
};

use super::channel::{
    CancelTracker, OUTBOUND_QUEUE_BYTES, release_bytes, request_workspace, within_byte_budget,
};
use super::work::WorkGuard;

/// Everything one spawned process task needs from its channel.
pub(super) struct ProcessContext {
    /// The Workspace this Computer serves when the start opens its runtime.
    pub(super) active_workspace: Arc<RwLock<PathBuf>>,
    /// Workspace roots this Computer previously served, which pinned Runs may
    /// still name.
    pub(super) workspace_history: Arc<Mutex<HashSet<PathBuf>>>,
    pub(super) hidden: Vec<PathBuf>,
    pub(super) denied: Vec<PathBuf>,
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
pub(super) struct ProcessTasks {
    handles: Mutex<Vec<JoinHandle<()>>>,
    /// Bounds `Start`/`Read`/`Peek`/`Write`/`List`, whose reads may wait for
    /// output for minutes.
    general_permits: Arc<Semaphore>,
    /// Bounds `ProcessStop` on its own, so a channel full of long reads can
    /// still stop a session.
    stop_permits: Arc<Semaphore>,
    /// The test-only rendezvous an answer reaches before its enqueue.
    #[cfg(all(test, feature = "test-support"))]
    answer_pause: Mutex<Option<answer_pause::Pause>>,
}

/// How many process frames other than `ProcessStop` may run at once in one
/// channel.
const MAX_IN_FLIGHT_PROCESS_TASKS: usize = 64;
/// How many `ProcessStop` frames may run at once in one channel.
const MAX_IN_FLIGHT_PROCESS_STOPS: usize = 32;

impl Default for ProcessTasks {
    fn default() -> Self {
        Self::with_permits(MAX_IN_FLIGHT_PROCESS_TASKS, MAX_IN_FLIGHT_PROCESS_STOPS)
    }
}

impl ProcessTasks {
    fn with_permits(general: usize, stop: usize) -> Self {
        Self {
            handles: Mutex::new(Vec::new()),
            general_permits: Arc::new(Semaphore::new(general)),
            stop_permits: Arc::new(Semaphore::new(stop)),
            #[cfg(all(test, feature = "test-support"))]
            answer_pause: Mutex::new(None),
        }
    }

    /// Arms the next answer with this frame id and returns its reached and
    /// release signals. Tests only.
    #[cfg(all(test, feature = "test-support"))]
    #[cfg_attr(windows, allow(dead_code))]
    pub(super) fn pause_next_answer_for_test(
        &self,
        id: u64,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        answer_pause::arm(&self.answer_pause, id)
    }

    /// Claims one permit for a frame, or returns `None` when its class is
    /// already at its bound.
    fn try_permit(&self, frame: &HostFrame) -> Option<OwnedSemaphorePermit> {
        let permits = if matches!(frame, HostFrame::ProcessStop { .. }) {
            &self.stop_permits
        } else {
            &self.general_permits
        };
        Arc::clone(permits).try_acquire_owned().ok()
    }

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
    /// waiting for a read that may sit out its five-minute bound.
    #[cfg(all(test, unix, feature = "test-support"))]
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

/// One served process frame: its answer and, for a start that committed, the
/// ticket that owes that answer.
struct Served {
    /// The frame that answers the Space.
    answer: DeviceFrame,
    /// The committed start this answer names. Its answer is queued through
    /// the ticket, which rolls the session back when the answer is refused or
    /// cannot be queued, and settles the start only after the enqueue.
    start: Option<StartTicket>,
    /// Whether the start's answer already carries the session's exit.
    ///
    /// The ticket settles the transaction with this: the answer is queued
    /// first, then the start is settled as ended, so a quick exit never wakes
    /// the Space a second time.
    start_exited: bool,
    /// Serializes a read or stop answer through its channel enqueue.
    ///
    /// It is held until the answer is queued, so the queue order is the commit
    /// order even when two frames for one session run concurrently.
    _answer_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Served {
    /// An answer that names no session.
    fn answered(answer: DeviceFrame) -> Self {
        Self {
            answer,
            start: None,
            start_exited: false,
            _answer_guard: None,
        }
    }
}

/// Serves one process frame on its own task.
///
/// Returns false when a refusal could not be queued, so the reader can end
/// the channel instead of leaving the Space waiting forever.
#[cfg(all(test, unix, feature = "test-support"))]
pub(super) fn spawn(context: ProcessContext, frame: HostFrame) -> bool {
    spawn_inner(context, frame, None)
}

/// Serves one process frame while holding the daemon's in-flight work guard.
pub(super) fn spawn_counted(
    context: ProcessContext,
    frame: HostFrame,
    work: Option<WorkGuard>,
) -> bool {
    spawn_inner(context, frame, work)
}

fn spawn_inner(context: ProcessContext, frame: HostFrame, work: Option<WorkGuard>) -> bool {
    // A Run's end is a notice, not a request: there is nothing to answer, and
    // ending the sessions must not wait for their exits.
    if let HostFrame::ProcessStopRun { bot, run } = &frame {
        context.processes.cancel_run(ProcessOwner { bot, run });
        return true;
    }
    // A scope stop is the Space's cascade, not an answer to a Run's tool call:
    // it names no request and expects no result frame.
    if let HostFrame::ProcessStopScope {
        bot,
        owner_key,
        session,
    } = &frame
    {
        context
            .processes
            .stop_scope(bot, owner_key.as_deref(), session.as_deref());
        return true;
    }
    // Claim the bound before touching the manager: a refused frame reserves
    // nothing, and a spawned task owns its permit until it ends. `ProcessStop`
    // draws from its own bound so a long read can never starve it.
    let Some(permit) = context.tasks.try_permit(&frame) else {
        let Some(id) = frame.request_id() else {
            return true;
        };
        let message = if matches!(frame, HostFrame::ProcessStop { .. }) {
            format!(
                "the Computer already has {MAX_IN_FLIGHT_PROCESS_STOPS} process stops in flight; retry shortly"
            )
        } else {
            format!(
                "the Computer already has {MAX_IN_FLIGHT_PROCESS_TASKS} process requests in flight; wait for one to finish and retry"
            )
        };
        return context.answer(DeviceFrame::Failed { id, message });
    };
    let request_id = frame.request_id();
    // Reserve the slot here, where the reader holds the frame, and not in
    // the task: a StopRun or a Cancel the reader serves next finds this
    // start in the registry instead of nothing. A task that never runs drops
    // its ticket, and with it the record.
    let reserved = match &frame {
        HostFrame::ProcessStart {
            id,
            bot,
            run,
            background,
            owner_key,
            ..
        } => Some(if *background {
            match owner_key {
                Some(owner_key) => {
                    context
                        .processes
                        .reserve_background_start(bot, run, owner_key, Some(*id))
                }
                None => {
                    Err("a background start names the owner key that keeps it reachable".to_owned())
                }
            }
        } else {
            context.processes.reserve_start(bot, run, Some(*id))
        }),
        _ => None,
    };
    let tasks = Arc::clone(&context.tasks);
    let task = tokio::spawn(async move {
        let _permit = permit;
        let _work = work;
        // Subscribe before any work: a stop or disconnect that already
        // happened must be seen here, and one that lands while the start waits
        // wakes this task.
        let mut stopped = context.stop.subscribe();
        let cancels = Arc::clone(&context.cancels);
        if *stopped.borrow() || cancels.is_cancelled(request_id) || context.processes.is_closed() {
            return;
        }
        let running = serve(&context, frame, reserved);
        tokio::pin!(running);
        // A stop or a cancellation already arrived outranks a start that is
        // finishing: those branches are polled first. They only end a waiting
        // start sooner; the manager's own commit and answer checks are what
        // refuse a start that was cancelled in the very poll it finished in.
        let answer = tokio::select! {
            biased;
            _ = stopped.changed() => None,
            _ = cancels.wait_for(request_id) => None,
            answer = &mut running => Some(answer),
        };
        let Some(mut served) = answer else {
            return;
        };
        #[cfg(all(test, feature = "test-support"))]
        answer_pause::wait(&context.tasks.answer_pause, request_id).await;
        let Some(start) = served.start.as_mut() else {
            // No session depends on this answer: one that cannot enter the
            // queue is simply not answered.
            let _ = context.answer(served.answer);
            return;
        };
        // The last word on a start. The ticket checks the Run, the Cancel, and
        // the channel, and queues the answer, all in one step against the
        // registry: a Cancel the reader served cannot be overtaken by the
        // answer of the start it cancelled. A refused or lost answer rolls
        // the session back, because the Space never learned its id. Only after
        // the answer is queued does the start settle, so a watch or an exit
        // event can never overtake the `ProcessStart` result.
        let _ = start.answer(served.start_exited, || context.answer(served.answer));
    });
    tasks.track(task);
    true
}

/// Serves one process frame and builds its answer.
async fn serve(
    context: &ProcessContext,
    frame: HostFrame,
    reserved: Option<Result<StartTicket, String>>,
) -> Served {
    // Wake any concurrent `ProcessRead(wait_ms)` holding `answer_lock` and
    // `read_lock` by signalling the session to end BEFORE waiting in line for
    // `answer_lock`. Commit and enqueue order remain serialized by `answer_guard`.
    if let HostFrame::ProcessStop {
        bot,
        run,
        session,
        owner_key,
        ..
    } = &frame
    {
        context
            .processes
            .request_stop(session_owner(bot, run, owner_key.as_deref()), session);
    }
    // A read or stop commits its next cursor inside the manager. Hold the
    // session's answer lock from that commit through the queue call, so a
    // slower answer cannot be queued after a newer one. A screen read touches
    // no cursor, so it does not need the lock.
    let answer_guard = match &frame {
        HostFrame::ProcessRead {
            bot,
            run,
            session,
            view,
            owner_key,
            ..
        } if view.is_stream() => context
            .processes
            .answer_guard(session_owner(bot, run, owner_key.as_deref()), session)
            .await
            .ok(),
        HostFrame::ProcessStop {
            bot,
            run,
            session,
            owner_key,
            ..
        } => context
            .processes
            .answer_guard(session_owner(bot, run, owner_key.as_deref()), session)
            .await
            .ok(),
        _ => None,
    };
    let answer = match frame {
        HostFrame::ProcessStart {
            id,
            bot,
            bot_folder,
            ensure_shared,
            run,
            command,
            pty,
            working_dir,
            working_dir_fallback,
            cwd,
            access,
            env,
            secret_files,
            wait_ms,
            background,
            owner_key,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            max_ttl_secs,
            unwatched_idle_ttl_secs,
            workspace: requested_workspace,
        } => {
            // The reader reserved the slot before this task existed, so a
            // Run's end, a Cancel, or a channel stop that landed since sees
            // this start and can refuse it. The ticket kills whatever the
            // start made if this task ends without answering.
            let mut ticket = match reserved {
                Some(Ok(ticket)) => ticket,
                Some(Err(message)) => return Served::answered(DeviceFrame::Failed { id, message }),
                None => {
                    return Served::answered(DeviceFrame::Failed {
                        id,
                        message: "the start reached its task without a reserved slot".to_owned(),
                    });
                }
            };
            if *context.stop.borrow()
                || context.cancels.is_cancelled(Some(id))
                || context.processes.is_closed()
                || ticket.is_cancelled()
            {
                return Served::answered(DeviceFrame::Failed {
                    id,
                    message: "the channel stopped before the session started".to_owned(),
                });
            }
            // The owner key marks a background session and nothing else: a
            // frame that mixes the two would let a Run-bound session outlive
            // its Run, or a background one be reached by Run.
            if background != owner_key.is_some() {
                return Served::answered(DeviceFrame::Failed {
                    id,
                    message: if background {
                        "a background start names the owner key that keeps it reachable".to_owned()
                    } else {
                        "an owner key marks a background session, and this start is not one"
                            .to_owned()
                    },
                });
            }
            // A watch is a one-shot wake for a background session; a Run-bound
            // session is already visible to the Run that owns it.
            let watch = match watch_idle_secs.filter(|secs| *secs > 0) {
                None => None,
                Some(secs) => {
                    if !background {
                        return Served::answered(DeviceFrame::Failed {
                            id,
                            message: "a silence watch is only for a background session".to_owned(),
                        });
                    }
                    Some(WatchRequest::from_secs(secs, watch_max_secs))
                }
            };
            let workspace = match request_workspace(
                requested_workspace.as_deref(),
                &context.active_workspace,
                &context.workspace_history,
                &context.hidden,
                &context.denied,
                context.worker,
            ) {
                Ok(workspace) => workspace,
                Err(message) => return Served::answered(DeviceFrame::Failed { id, message }),
            };
            let requested_working_dir = working_dir;
            let (working_dir, precheck_note) = crate::resident::working_directory_with_fallback(
                requested_working_dir.as_deref(),
                working_dir_fallback,
                context.worker,
            );
            let runtime = match bot_runtime(
                &workspace,
                &context.hidden,
                &context.denied,
                &context.runtimes,
                &bot,
                bot_folder.as_deref(),
                &access,
                working_dir.as_deref(),
                working_dir_fallback,
                ensure_shared,
                context.worker,
            ) {
                Ok(runtime) => runtime,
                Err(message) => return Served::answered(DeviceFrame::Failed { id, message }),
            };
            let fallback_note = precheck_note.or_else(|| {
                runtime.cwd_fallback().then(|| {
                    crate::resident::configured_folder_fallback_note(
                        requested_working_dir.as_deref().unwrap_or_default(),
                    )
                })
            });
            let started = context
                .processes
                .start(
                    &mut ticket,
                    &runtime,
                    ProcessStartRequest {
                        bot: &bot,
                        run: &run,
                        command: &command,
                        cwd: cwd.as_deref(),
                        pty,
                        wait: Duration::from_millis(wait_ms),
                        env: &env,
                        secret_files: &secret_files,
                        background,
                        owner_key: owner_key.as_deref(),
                        label: label.as_deref(),
                        notify_on_exit: notify_on_exit && background,
                        watch,
                        max_ttl: max_ttl_secs
                            .filter(|secs| *secs > 0)
                            .map(Duration::from_secs),
                        unwatched_idle_ttl: unwatched_idle_ttl_secs
                            .filter(|secs| *secs > 0)
                            .map(Duration::from_secs),
                    },
                )
                .await;
            return match started {
                // The start committed and owes this answer. The ticket leaves
                // with it; dropping it unanswered rolls the session back.
                Ok(mut reply) => {
                    if let Some(note) = fallback_note {
                        reply.note = Some(match reply.note.take() {
                            Some(existing) => format!("{note}\n{existing}"),
                            None => note,
                        });
                    }
                    Served {
                        start_exited: reply.exited,
                        answer: session_answer(id, Ok(reply)),
                        start: Some(ticket),
                        _answer_guard: None,
                    }
                }
                Err(message) => Served::answered(DeviceFrame::Failed { id, message }),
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
            wait_for_exit,
            owner_key,
            view,
            watch_idle_secs,
            watch_max_secs,
        } => {
            let read = context
                .processes
                .read(
                    session_owner(&bot, &run, owner_key.as_deref()),
                    &session,
                    ProcessCursors {
                        stdout: stdout_cursor,
                        stderr: stderr_cursor,
                    },
                    Duration::from_millis(wait_ms),
                    wait_for_exit,
                    view,
                    watch_idle_secs
                        .map(|secs| WatchUpdate::from_secs_with_max(secs, watch_max_secs)),
                )
                .await;
            session_answer(id, read)
        }
        HostFrame::ProcessPeek {
            id,
            bot,
            session,
            owner_key,
            view,
        } => {
            let peeked = context
                .processes
                .peek(session_owner(&bot, "", Some(&owner_key)), &session, view)
                .await;
            session_answer(id, peeked)
        }
        HostFrame::ProcessWrite {
            id,
            bot,
            run,
            session,
            input,
            signal,
            owner_key,
            watch_idle_secs,
            watch_max_secs,
        } => {
            let written = context
                .processes
                .write(
                    session_owner(&bot, &run, owner_key.as_deref()),
                    &session,
                    input.as_deref(),
                    signal,
                    watch_idle_secs
                        .map(|secs| WatchUpdate::from_secs_with_max(secs, watch_max_secs)),
                )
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
            owner_key,
        } => {
            let stopped = context
                .processes
                .stop(
                    session_owner(&bot, &run, owner_key.as_deref()),
                    &session,
                    ProcessCursors {
                        stdout: stdout_cursor,
                        stderr: stderr_cursor,
                    },
                )
                .await;
            session_answer(id, stopped)
        }
        HostFrame::ProcessList {
            id,
            bot,
            run,
            owner_key,
            include_all_background,
        } => {
            let listed = context
                .processes
                .list_for(&bot, &run, owner_key.as_deref(), include_all_background)
                .await;
            match serde_json::to_string(&listed) {
                Ok(text) => DeviceFrame::Result {
                    id,
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full(text),
                    picture: None,
                    ui_preview: None,
                },
                Err(error) => DeviceFrame::Failed {
                    id,
                    message: format!("cannot describe the sessions: {error}"),
                },
            }
        }
        HostFrame::CodingTranscriptSlice {
            id,
            bot,
            bot_folder,
            workspace,
            tool,
            agent_session_id,
            started_at,
            ended_at,
        } => {
            let workspace = match request_workspace(
                workspace.as_deref(),
                &context.active_workspace,
                &context.workspace_history,
                &context.hidden,
                &context.denied,
                context.worker,
            ) {
                Ok(workspace) => workspace,
                Err(message) => return Served::answered(DeviceFrame::Failed { id, message }),
            };
            let runtime = match bot_runtime(
                &workspace,
                &context.hidden,
                &context.denied,
                &context.runtimes,
                &bot,
                bot_folder.as_deref(),
                &crate::channel::AccessFrame::default(),
                None,
                false,
                false,
                context.worker,
            ) {
                Ok(runtime) => runtime,
                Err(message) => return Served::answered(DeviceFrame::Failed { id, message }),
            };
            match runtime
                .coding_transcript_slice(tool, &agent_session_id, started_at, ended_at)
                .await
            {
                Ok(slice) => match serde_json::to_string(&slice) {
                    Ok(text) => DeviceFrame::Result {
                        id,
                        status: ActionStatus::Succeeded,
                        output: ToolOutput::full(text),
                        picture: None,
                        ui_preview: None,
                    },
                    Err(error) => DeviceFrame::Failed {
                        id,
                        message: format!("cannot describe the transcript slice: {error}"),
                    },
                },
                Err(message) => DeviceFrame::Failed { id, message },
            }
        }
        // A stop-run or scope notice is answered where the frame arrives, and
        // no other frame reaches this task.
        HostFrame::ProcessStopRun { .. } | HostFrame::ProcessStopScope { .. } => DeviceFrame::Pong,
        other => DeviceFrame::Failed {
            id: other.request_id().unwrap_or_default(),
            message: "a non-process frame reached the process task".to_owned(),
        },
    };
    Served {
        answer,
        start: None,
        start_exited: false,
        _answer_guard: answer_guard,
    }
}

/// Builds the identity one process frame presents for its session.
fn session_owner<'a>(bot: &'a str, run: &'a str, owner_key: Option<&'a str>) -> SessionOwner<'a> {
    match owner_key {
        Some(owner_key) => SessionOwner::Background { bot, owner_key },
        None => SessionOwner::Run(ProcessOwner { bot, run }),
    }
}

/// A test-only pause between building one answer and queueing it.
///
/// It reproduces the queue-order race deterministically: a test arms one
/// frame id, waits until that answer is built, lets a second read run, and
/// then releases the first. With the per-session answer lock the second read
/// cannot overtake the first.
#[cfg(all(test, feature = "test-support"))]
mod answer_pause {
    use std::sync::{Arc, Mutex};

    use tokio::sync::Notify;

    pub(super) struct Pause {
        id: u64,
        reached: Arc<Notify>,
        release: Arc<Notify>,
    }

    /// Arms one answer id and returns the reached and release signals.
    #[cfg_attr(windows, allow(dead_code))]
    pub(super) fn arm(slot: &Mutex<Option<Pause>>, id: u64) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(Pause {
            id,
            reached: Arc::clone(&reached),
            release: Arc::clone(&release),
        });
        (reached, release)
    }

    /// Waits before one armed answer enters the queue.
    pub(super) async fn wait(slot: &Mutex<Option<Pause>>, id: Option<u64>) {
        let pause = {
            let mut slot = slot.lock().unwrap_or_else(|error| error.into_inner());
            match slot.as_ref() {
                Some(pause) if Some(pause.id) == id => slot.take(),
                _ => None,
            }
        };
        if let Some(pause) = pause {
            pause.reached.notify_one();
            pause.release.notified().await;
        }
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
                ui_preview: None,
            },
            Err(error) => DeviceFrame::Failed {
                id,
                message: format!("cannot describe the session: {error}"),
            },
        },
        Err(message) => DeviceFrame::Failed { id, message },
    }
}

// The cases drive a POSIX shell: Windows serves its managed sessions over
// pipes and its own Job, which `local::process_sessions` covers instead.
#[cfg(all(test, unix, feature = "test-support"))]
mod tests {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex, RwLock};
    use std::time::Duration;

    use tokio::sync::{mpsc, watch};

    use crate::{DeviceFrame, HostFrame, channel::AccessFrame};
    use neha_computer::local::{ProcessManager, ProcessOwner};

    use super::{ProcessContext, ProcessTasks, spawn};
    use neha_computer::local::{wait_for_exit, wait_for_pid};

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
            active_workspace: Arc::new(RwLock::new(workspace.to_path_buf())),
            workspace_history: Arc::new(Mutex::new(HashSet::new())),
            hidden: Vec::new(),
            denied: Vec::new(),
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
            working_dir_fallback: false,
            id: 1,
            bot: bot.to_owned(),
            bot_folder: None,
            ensure_shared: false,
            run: run.to_owned(),
            command: format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
            pty: false,
            working_dir: None,
            cwd: None,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms,

            background: false,
            owner_key: None,
            label: None,
            notify_on_exit: false,
            watch_idle_secs: None,
            watch_max_secs: None,
            max_ttl_secs: None,
            unwatched_idle_ttl_secs: None,

            workspace: None,
        }
    }

    /// The start's records must be gone once the frame task ends; the test
    /// waits for that task instead of shutting the manager down over a leaked
    /// session.
    async fn assert_no_records(processes: &ProcessManager, owner: ProcessOwner<'_>) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !processes.list(owner).await.sessions.is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the cancelled start kept a session record"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            processes.starts_in_flight(),
            0,
            "the cancelled start kept its reserved record"
        );
    }

    /// The start's process and its records must be gone once the frame task
    /// ends. Liveness is the platform's own answer: a filesystem such as
    /// `/proc` is missing on some platforms, where waiting for it to lose the
    /// process would return at once and prove nothing.
    async fn assert_rolled_back(processes: &ProcessManager, owner: ProcessOwner<'_>, pid: u32) {
        assert_no_records(processes, owner).await;
        wait_for_exit(pid).await;
    }

    #[tokio::test]
    async fn coding_transcript_slice_rpc_answers_the_window_and_refuses_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut received) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        let first_context = context(
            &workspace,
            &bot,
            &processes,
            answers.clone(),
            stop.clone(),
            &tasks,
        );
        let root = workspace.join(&bot);
        let transcript = root
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join("agy-daemon-1")
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        std::fs::write(
            &transcript,
            concat!(
                "{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-daemon-1\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"OLD_PRIVATE\"}\n",
                "{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-daemon-1\",\"created_at\":\"2026-12-30T12:00:00Z\",\"content\":\"<USER_REQUEST>Daemon prompt.</USER_REQUEST>\"}\n",
                "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-daemon-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"Daemon reply.\"}\n",
            ),
        )
        .unwrap();
        let started_at: neha::time::Timestamp = "2026-12-30T12:00:00Z".parse().unwrap();
        let ended_at: neha::time::Timestamp = "2026-12-30T12:01:00Z".parse().unwrap();
        spawn(
            first_context,
            HostFrame::CodingTranscriptSlice {
                id: 9,
                bot: bot.clone(),
                bot_folder: None,
                workspace: None,
                tool: neha::coding_conversation::CodingAgentKind::Agy,
                agent_session_id: "agy-daemon-1".to_owned(),
                started_at,
                ended_at,
            },
        );
        let (text, _) = received.recv().await.expect("the slice answers");
        let DeviceFrame::Result {
            id, status, output, ..
        } = serde_json::from_str::<DeviceFrame>(&text).unwrap()
        else {
            panic!("the slice failed: {text}");
        };
        assert_eq!(id, 9);
        assert_eq!(status, crate::ActionStatus::Succeeded);
        let slice: neha::coding_transcript::CodingTranscriptSlice =
            serde_json::from_str(&output.text).unwrap();
        assert!(slice.readable);
        assert_eq!(slice.prompt.as_deref(), Some("Daemon prompt."));
        assert_eq!(slice.replies, vec!["Daemon reply.".to_owned()]);
        assert!(!format!("{slice:?}").contains("OLD_PRIVATE"));

        #[cfg(unix)]
        {
            let external = tempfile::tempdir().unwrap();
            let secret = external.path().join("secret.jsonl");
            std::fs::write(
                &secret,
                "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"SYMLINK_SECRET\"}\n",
            )
            .unwrap();
            let link = root
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain")
                .join("agy-daemon-sym")
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let refusal_context = context(
                &workspace,
                &bot,
                &processes,
                answers.clone(),
                stop.clone(),
                &tasks,
            );
            spawn(
                refusal_context,
                HostFrame::CodingTranscriptSlice {
                    id: 10,
                    bot,
                    bot_folder: None,
                    workspace: None,
                    tool: neha::coding_conversation::CodingAgentKind::Agy,
                    agent_session_id: "agy-daemon-sym".to_owned(),
                    started_at,
                    ended_at,
                },
            );
            let (text, _) = received.recv().await.expect("the refusal answers");
            let DeviceFrame::Failed { id, message } =
                serde_json::from_str::<DeviceFrame>(&text).unwrap()
            else {
                panic!("the symlink slice must be refused: {text}");
            };
            assert_eq!(id, 10);
            assert!(message.contains("symlink"), "{message}");
            assert!(!message.contains("SYMLINK_SECRET"));
        }
        processes.shutdown_and_wait().await;
    }

    /// Two concurrent reads from the same cursor must reach the Space in
    /// commit order. The first answer is paused before its enqueue; the second
    /// read must not overtake it, and the boundary the Space is left at must
    /// remain readable afterwards.
    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_read_answers_keep_the_commit_order() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let run = neha::id::Id::new().to_string();
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut received) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        let first_context = context(
            &workspace,
            &bot,
            &processes,
            answers.clone(),
            stop.clone(),
            &tasks,
        );
        let second_context = context(
            &workspace,
            &bot,
            &processes,
            answers.clone(),
            stop.clone(),
            &tasks,
        );
        let start = HostFrame::ProcessStart {
            working_dir_fallback: false,
            id: 1,
            bot: bot.clone(),
            bot_folder: None,
            ensure_shared: false,
            run: run.clone(),
            command: "printf '12345'; sleep 2".to_owned(),
            pty: false,
            working_dir: None,
            cwd: None,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms: 0,

            background: false,
            owner_key: None,
            label: None,
            notify_on_exit: false,
            watch_idle_secs: None,
            watch_max_secs: None,
            max_ttl_secs: None,
            unwatched_idle_ttl_secs: None,

            workspace: None,
        };
        spawn(first_context, start);
        let (text, _) = received.recv().await.expect("the start answers");
        let DeviceFrame::Result { .. } = serde_json::from_str::<DeviceFrame>(&text).unwrap() else {
            panic!("the start failed: {text}");
        };
        // The start answer carries the session id in its reply payload.
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&text).unwrap()
        else {
            unreachable!()
        };
        let started: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
        let session = started.session;

        let read = |id: u64| HostFrame::ProcessRead {
            id,
            bot: bot.clone(),
            run: run.clone(),
            session: session.clone(),
            stdout_cursor: 0,
            stderr_cursor: 0,
            wait_ms: 0,
            wait_for_exit: false,

            owner_key: None,
            view: neha_computer::channel::ProcessReadView::Stream,
            watch_idle_secs: None,
            watch_max_secs: None,
        };
        let (reached, release) = tasks.pause_next_answer_for_test(101);
        spawn(second_context, read(101));
        reached.notified().await;
        // The first answer has been built and paused before its enqueue. A
        // second read must wait for the per-session answer lock, not answer.
        let third_context = context(
            &workspace,
            &bot,
            &processes,
            answers.clone(),
            stop.clone(),
            &tasks,
        );
        spawn(third_context, read(102));
        assert!(
            tokio::time::timeout(Duration::from_millis(300), received.recv())
                .await
                .is_err(),
            "a concurrent read overtook the paused answer"
        );
        release.notify_one();
        let (first, _) = received.recv().await.expect("the first answer arrives");
        let (second, _) = received.recv().await.expect("the second answer arrives");
        let answer = |text: &str| {
            let DeviceFrame::Result { id, output, .. } =
                serde_json::from_str::<DeviceFrame>(text).unwrap()
            else {
                panic!("a read failed: {text}");
            };
            let reply: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
            (id, reply.stdout.next_cursor)
        };
        let (first_id, first_next) = answer(&first);
        let (second_id, second_next) = answer(&second);
        assert_eq!((first_id, second_id), (101, 102));
        assert!(
            second_next >= first_next,
            "answers were queued out of commit order: {first_next} then {second_next}"
        );
        // The boundary the Space ends on is still readable.
        processes
            .read(
                ProcessOwner {
                    bot: &bot,
                    run: &run,
                },
                &session,
                neha_computer::local::ProcessCursors {
                    stdout: second_next.max(first_next),
                    stderr: 0,
                },
                Duration::ZERO,
                false,
                neha_computer::channel::ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the committed boundary remains readable");
        let _ = processes
            .stop(
                ProcessOwner {
                    bot: &bot,
                    run: &run,
                },
                &session,
                neha_computer::local::ProcessCursors {
                    stdout: second_next.max(first_next),
                    stderr: 0,
                },
            )
            .await;
        tasks.join_all().await;
    }

    /// A Run's end that the reader serves right after the start frame, before
    /// the start's task has run at all, finds the start already reserved:
    /// nothing is started and no record stays.
    #[tokio::test]
    async fn a_stop_run_before_the_start_task_runs_leaves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let pid_file = workspace.join("pid");
        let processes = Arc::new(ProcessManager::new());
        let (answers, _outgoing) = mpsc::channel(16);
        let (stop, _stop_receiver) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        // Both frames are handed over before this thread yields, so on the
        // single-threaded runtime the start's task has not been polled once
        // when the reader serves the Run's end.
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
        assert_no_records(&processes, owner).await;
        assert!(
            !pid_file.exists(),
            "the refused start ran no command: {pid_file:?}"
        );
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
        let pid = wait_for_pid(&pid_file).await;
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
        let pid = wait_for_pid(&pid_file).await;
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
        let pid = wait_for_pid(&pid_file).await;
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
                working_dir_fallback: false,
                id: 1,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                run: "run-1".to_owned(),
                // The command proves it started, then keeps running.
                command: format!(
                    "echo $$ > '{}'; echo ready; exec sleep 30",
                    pid_file.display()
                ),
                pty: false,
                working_dir: None,
                cwd: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 200,

                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
        );
        let pid = wait_for_pid(&pid_file).await;
        // Wait for the frame task itself: the rollback happens before it ends,
        // so no trailing shutdown can hide a leaked session.
        tasks.join_all().await;
        let owner = ProcessOwner {
            bot: &bot,
            run: "run-1",
        };
        assert_rolled_back(&processes, owner, pid).await;
    }

    /// A `ProcessStop` arriving while a `ProcessRead(wait_ms = 30_000)` holds
    /// the session's `answer_lock` must kill the session up front so the read
    /// wakes immediately and both replies arrive without waiting 30 seconds.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_stop_unblocks_waiting_process_read_frame() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let run = neha::id::Id::new().to_string();
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut received) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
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
            HostFrame::ProcessStart {
                working_dir_fallback: false,
                id: 1,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                run: run.clone(),
                command: "exec sleep 30".to_owned(),
                pty: false,
                working_dir: None,
                cwd: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 0,

                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
        );
        let (text, _) = received.recv().await.expect("start answers");
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&text).unwrap()
        else {
            panic!("start failed: {text}");
        };
        let started: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
        let session = started.session;

        // Start a 30-second blocking read holding `answer_lock` and `read_lock`.
        spawn(
            context(
                &workspace,
                &bot,
                &processes,
                answers.clone(),
                stop.clone(),
                &tasks,
            ),
            HostFrame::ProcessRead {
                id: 2,
                bot: bot.clone(),
                run: run.clone(),
                session: session.clone(),
                stdout_cursor: 0,
                stderr_cursor: 0,
                wait_ms: 30_000,
                wait_for_exit: false,

                owner_key: None,
                view: neha_computer::channel::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        );
        tokio::time::sleep(Duration::from_millis(50)).await;

        let begin = std::time::Instant::now();
        spawn(
            context(
                &workspace,
                &bot,
                &processes,
                answers.clone(),
                stop.clone(),
                &tasks,
            ),
            HostFrame::ProcessStop {
                id: 3,
                bot: bot.clone(),
                run: run.clone(),
                session: session.clone(),
                stdout_cursor: 0,
                stderr_cursor: 0,

                owner_key: None,
            },
        );

        let (first, _) = tokio::time::timeout(Duration::from_secs(5), received.recv())
            .await
            .expect("first reply arrives promptly")
            .expect("channel open");
        let (second, _) = tokio::time::timeout(Duration::from_secs(5), received.recv())
            .await
            .expect("second reply arrives promptly")
            .expect("channel open");
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "stop stalled behind 30s read: {:?}",
            begin.elapsed()
        );
        let ids: Vec<u64> = [first, second]
            .into_iter()
            .map(
                |raw| match serde_json::from_str::<DeviceFrame>(&raw).unwrap() {
                    DeviceFrame::Result { id, .. } => id,
                    other => panic!("unexpected frame: {other:?}"),
                },
            )
            .collect();
        // Read acquired `answer_lock` first, so commit/enqueue order stays [2, 3].
        assert_eq!(ids, vec![2, 3]);
        tasks.join_all().await;
    }

    /// The general process bound refuses a new request at once, while a
    /// `ProcessStop` still draws from its own bound and ends the long read
    /// without waiting for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_process_request_bound_still_admits_a_stop() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let run = neha::id::Id::new().to_string();
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut received) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::with_permits(1, 1));
        spawn(
            context(
                &workspace,
                &bot,
                &processes,
                answers.clone(),
                stop.clone(),
                &tasks,
            ),
            HostFrame::ProcessStart {
                working_dir_fallback: false,
                id: 1,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                run: run.clone(),
                command: "exec sleep 30".to_owned(),
                pty: false,
                working_dir: None,
                cwd: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 0,

                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
        );
        let (text, _) = received.recv().await.expect("start answers");
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&text).unwrap()
        else {
            panic!("start failed: {text}");
        };
        let started: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
        let session = started.session;
        // Let the start task finish and release the only general permit.
        tasks.join_all().await;

        // One long read now holds the whole general bound.
        spawn(
            context(
                &workspace,
                &bot,
                &processes,
                answers.clone(),
                stop.clone(),
                &tasks,
            ),
            HostFrame::ProcessRead {
                id: 2,
                bot: bot.clone(),
                run: run.clone(),
                session: session.clone(),
                stdout_cursor: 0,
                stderr_cursor: 0,
                wait_ms: 30_000,
                wait_for_exit: false,

                owner_key: None,
                view: neha_computer::channel::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            spawn(
                context(
                    &workspace,
                    &bot,
                    &processes,
                    answers.clone(),
                    stop.clone(),
                    &tasks,
                ),
                HostFrame::ProcessList {
                    id: 4,
                    bot: bot.clone(),
                    run: run.clone(),
                    owner_key: None,
                    include_all_background: false,
                },
            ),
            "the refusal itself is queued"
        );
        let (refusal, _) = tokio::time::timeout(Duration::from_secs(5), received.recv())
            .await
            .expect("the refusal arrives promptly")
            .expect("the channel stays open");
        match serde_json::from_str::<DeviceFrame>(&refusal).unwrap() {
            DeviceFrame::Failed { id, message } => {
                assert_eq!(id, 4);
                assert!(message.contains("in flight"), "{message}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }

        let begin = std::time::Instant::now();
        assert!(
            spawn(
                context(
                    &workspace,
                    &bot,
                    &processes,
                    answers.clone(),
                    stop.clone(),
                    &tasks,
                ),
                HostFrame::ProcessStop {
                    id: 3,
                    bot: bot.clone(),
                    run: run.clone(),
                    session: session.clone(),
                    stdout_cursor: 0,
                    stderr_cursor: 0,

                    owner_key: None,
                },
            ),
            "a stop is admitted on its own bound"
        );
        let (first, _) = tokio::time::timeout(Duration::from_secs(5), received.recv())
            .await
            .expect("first reply arrives promptly")
            .expect("channel open");
        let (second, _) = tokio::time::timeout(Duration::from_secs(5), received.recv())
            .await
            .expect("second reply arrives promptly")
            .expect("channel open");
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "stop stalled behind the 30s read: {:?}",
            begin.elapsed()
        );
        let ids: Vec<u64> = [first, second]
            .into_iter()
            .map(
                |raw| match serde_json::from_str::<DeviceFrame>(&raw).unwrap() {
                    DeviceFrame::Result { id, .. } => id,
                    other => panic!("unexpected frame: {other:?}"),
                },
            )
            .collect();
        assert_eq!(ids, vec![2, 3]);
        tasks.join_all().await;
    }

    /// A process that exits while its start waits for the first output must
    /// still answer, and must not name a watch it can no longer arm.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_quick_exit_background_start_answers_without_a_watch() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut outgoing) = mpsc::channel(16);
        let (stop, _stop_receiver) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        spawn(
            context(&workspace, &bot, &processes, answers, stop, &tasks),
            HostFrame::ProcessStart {
                working_dir_fallback: false,
                id: 7,
                bot: bot.clone(),
                bot_folder: None,
                ensure_shared: false,
                run: "run-1".to_owned(),
                command: "true".to_owned(),
                pty: false,
                working_dir: None,
                cwd: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 5_000,
                background: true,
                owner_key: Some("owner-1".to_owned()),
                label: None,
                notify_on_exit: false,
                watch_idle_secs: Some(10),
                watch_max_secs: Some(60),
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
        );
        let (text, _) = tokio::time::timeout(Duration::from_secs(10), outgoing.recv())
            .await
            .expect("the start answers")
            .expect("the channel stays open");
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&text).expect("a result frame")
        else {
            panic!("a quick exit must answer, not fail: {text}");
        };
        let reply: crate::ProcessReply = serde_json::from_str(&output.text).expect("a reply");
        assert!(reply.exited, "the answer carries the exit");
        assert_eq!(reply.watch_id, None, "an ended session names no watch");
        tasks.join_all().await;
        assert_eq!(processes.shutdown_and_wait().await, 0);
    }
}

#[cfg(all(test, unix, feature = "test-support"))]
mod fallback_tests {
    use std::collections::HashSet;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex, RwLock};

    use tokio::sync::{mpsc, watch};

    use super::{ProcessContext, ProcessTasks, spawn};
    use crate::{DeviceFrame, HostFrame};
    use neha_computer::channel::AccessFrame;
    use neha_computer::local::ProcessManager;

    #[tokio::test]
    async fn a_missing_configured_folder_notes_the_process_reply() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let bot = neha::id::Id::new().to_string();
        let run = neha::id::Id::new().to_string();
        std::fs::create_dir_all(workspace.join(&bot)).unwrap();
        let missing = temp.path().join("missing");
        let missing_text = missing.to_string_lossy().into_owned();
        let expected = format!(
            "note: configured working folder \"{missing_text}\" was not found; using Bot workspace"
        );
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut received) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        let context = ProcessContext {
            active_workspace: Arc::new(RwLock::new(workspace.to_path_buf())),
            workspace_history: Arc::new(Mutex::new(HashSet::new())),
            hidden: Vec::new(),
            denied: Vec::new(),
            runtimes: Arc::default(),
            worker: false,
            processes: Arc::clone(&processes),
            answers,
            outbound_bytes: Arc::new(AtomicUsize::new(0)),
            stop,
            cancels: Arc::new(super::super::channel::CancelTracker::default()),
            tasks: Arc::clone(&tasks),
        };
        spawn(
            context,
            HostFrame::ProcessStart {
                id: 1,
                bot,
                bot_folder: None,
                ensure_shared: false,
                run,
                command: "printf 'ok'".to_owned(),
                pty: false,
                working_dir: Some(missing_text),
                working_dir_fallback: true,
                cwd: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 500,
                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
        );
        let (text, _) = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv())
            .await
            .expect("the start answers")
            .expect("the answer arrives");
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&text).unwrap()
        else {
            panic!("the start failed: {text}");
        };
        let reply: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
        assert_eq!(reply.note.as_deref(), Some(expected.as_str()));
        tasks.join_all().await;
        assert_eq!(processes.shutdown_and_wait().await, 0);
    }

    #[cfg(unix)]
    struct RestorePermissions(std::path::PathBuf);

    #[cfg(unix)]
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(
                &self.0,
                std::os::unix::fs::PermissionsExt::from_mode(0o755),
            );
        }
    }

    /// Starts one short native process with the given configured working
    /// directory and returns the raw answer frame.
    async fn start_with_working_dir(
        workspace: &std::path::Path,
        working_dir: Option<String>,
        fallback: bool,
    ) -> String {
        let bot = neha::id::Id::new().to_string();
        let run = neha::id::Id::new().to_string();
        std::fs::create_dir_all(workspace.join(&bot)).unwrap();
        let processes = Arc::new(ProcessManager::new());
        let (answers, mut received) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
        let tasks = Arc::new(ProcessTasks::default());
        let context = ProcessContext {
            active_workspace: Arc::new(RwLock::new(workspace.to_path_buf())),
            workspace_history: Arc::new(Mutex::new(HashSet::new())),
            hidden: Vec::new(),
            denied: Vec::new(),
            runtimes: Arc::default(),
            worker: false,
            processes: Arc::clone(&processes),
            answers,
            outbound_bytes: Arc::new(AtomicUsize::new(0)),
            stop,
            cancels: Arc::new(super::super::channel::CancelTracker::default()),
            tasks: Arc::clone(&tasks),
        };
        spawn(
            context,
            HostFrame::ProcessStart {
                id: 1,
                bot,
                bot_folder: None,
                ensure_shared: false,
                run,
                command: "printf 'ok'".to_owned(),
                pty: false,
                working_dir,
                working_dir_fallback: fallback,
                cwd: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 500,
                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
        );
        let (text, _) = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv())
            .await
            .expect("the start answers")
            .expect("the answer arrives");
        tasks.join_all().await;
        assert_eq!(processes.shutdown_and_wait().await, 0);
        text
    }

    #[tokio::test]
    async fn a_non_folder_configured_folder_notes_the_process_reply() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let blocked = temp.path().join("blocked");
        std::fs::write(&blocked, "not a folder").unwrap();
        let blocked_text = blocked.to_string_lossy().into_owned();
        let answer = start_with_working_dir(&workspace, Some(blocked_text.clone()), true).await;
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&answer).unwrap()
        else {
            panic!("a non-folder configured path falls back: {answer}");
        };
        let reply: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
        let expected = format!(
            "note: configured working folder \"{blocked_text}\" was not found; using Bot workspace"
        );
        assert_eq!(reply.note.as_deref(), Some(expected.as_str()));
    }

    #[tokio::test]
    async fn a_disappeared_configured_folder_notes_the_process_reply() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::remove_dir(&project).unwrap();
        let project_text = project.to_string_lossy().into_owned();
        let answer = start_with_working_dir(&workspace, Some(project_text.clone()), true).await;
        let DeviceFrame::Result { output, .. } =
            serde_json::from_str::<DeviceFrame>(&answer).unwrap()
        else {
            panic!("a disappeared configured folder falls back: {answer}");
        };
        let reply: crate::ProcessReply = serde_json::from_str(&output.text).unwrap();
        let expected = format!(
            "note: configured working folder \"{project_text}\" was not found; using Bot workspace"
        );
        assert_eq!(reply.note.as_deref(), Some(expected.as_str()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_permission_denied_configured_folder_fails_the_process_start() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let parent = temp.path().join("locked");
        let child = parent.join("project");
        std::fs::create_dir_all(&child).unwrap();
        let restore = RestorePermissions(parent.clone());
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::metadata(&child).is_ok() {
            // A root-run test cannot observe a permission denial.
            return;
        }
        let child_text = child.to_string_lossy().into_owned();
        let answer = start_with_working_dir(&workspace, Some(child_text), true).await;
        drop(restore);
        let DeviceFrame::Failed { message, .. } =
            serde_json::from_str::<DeviceFrame>(&answer).unwrap()
        else {
            panic!("the permission error fails the start: {answer}");
        };
        assert!(message.contains("Permission denied"), "{message}");
    }
}
