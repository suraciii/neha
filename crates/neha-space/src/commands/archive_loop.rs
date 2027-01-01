//! Background sweep that silently archives finished Tasks after seven quiet
//! days.
//!
//! Only a Thread bound to a completed or canceled Task whose container is
//! active can be selected. Each candidate is re-read under the container lock
//! and checked through the same D2 archive guard as the manual write path
//! before one `ThreadArchived { source: Auto }` event is appended with the
//! container owner as author, the Thread's unread watermark cleared in the same
//! transaction, and deferred wakes cleared afterwards.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, TaskState, ThreadArchiveSource, ThreadArchived};
use neha::surface::ArchiveFilter;
use neha::time::Timestamp;
use neha_bot::expiry::timestamp_after;
use neha_record::state::{StateAccess as _, TaskView, ThreadView};
use neha_record_sql::store::{AppendRequest, StoreError, ThreadReadClear};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::commands::context::env::BoardEnv;
use crate::commands::plane::CommandPlane;

/// How long a finished Task's Thread must stay quiet before it auto-archives.
pub(crate) const ARCHIVE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How often the background loop scans for due finished Tasks.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most Threads one sweep archives.
pub(crate) const MAX_ARCHIVES_PER_ROUND: usize = 20;

/// A small pause between writes so one sweep never bursts the store.
const WRITE_THROTTLE: Duration = Duration::from_millis(10);

/// A gate the hosting open provides: true once the deployment stopped opening.
pub(crate) type StartupHalt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Test-only override for the PostgreSQL N-1 archive write gate, keyed by Space.
#[cfg(test)]
static UNWRITABLE_SPACES: std::sync::Mutex<Option<std::collections::HashSet<Id>>> =
    std::sync::Mutex::new(None);

/// Forces the archive loop to observe a closed PostgreSQL archive write gate.
#[cfg(test)]
pub(crate) fn force_archive_unwritable_for_test(space: Id, unwritable: bool) {
    let mut spaces = UNWRITABLE_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let set = spaces.get_or_insert_with(std::collections::HashSet::new);
    if unwritable {
        set.insert(space);
    } else {
        set.remove(&space);
    }
}

/// Returns whether a test forced the archive write gate closed for this Space.
#[cfg(test)]
fn forced_unwritable(space_id: &str) -> bool {
    let Some(space) = space_id.parse::<Id>().ok() else {
        return false;
    };
    UNWRITABLE_SPACES
        .lock()
        .ok()
        .and_then(|spaces| spaces.as_ref().map(|set| set.contains(&space)))
        .unwrap_or(false)
}

/// Returns whether a startup scan or sweep must stop before acting.
fn startup_stopped(plane: &CommandPlane, halt: Option<&StartupHalt>) -> bool {
    plane.is_closed() || plane.runs.draining() || halt.is_some_and(|halt| halt())
}

/// What one sweep did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RoundReport {
    /// Threads archived in this sweep.
    pub(crate) archived: usize,
    /// Candidates skipped because they were no longer due or were blocked.
    pub(crate) skipped: usize,
    /// Whether the store closed or moved ownership mid-sweep.
    pub(crate) stop: bool,
}

struct Candidate {
    task: Id,
    chat: Id,
    thread: Id,
    quiet_since: i64,
}

fn quiet_since(thread: &ThreadView, task: &TaskView) -> i64 {
    let changed = task.state_changed_at.unwrap_or(task.created);
    thread
        .last_activity
        .as_microseconds()
        .max(changed.as_microseconds())
}

fn archive_cutoff(now: Timestamp) -> i64 {
    let after = i64::try_from(ARCHIVE_AFTER.as_micros()).unwrap_or(i64::MAX);
    now.as_microseconds().saturating_sub(after)
}

/// Reads the finished Tasks whose quiet period has reached [`ARCHIVE_AFTER`].
///
/// The candidate scan is one bounded Task query across the active threaded
/// containers plus one batched Thread read for those Tasks' Threads, so the
/// hourly sweep never queries per Task.
async fn due_candidates(env: &BoardEnv<'_>) -> Result<Vec<Candidate>, StoreError> {
    let (containers, owners) = {
        let state = env
            .core
            .state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        let mut containers = Vec::new();
        let mut owners = HashMap::new();
        for group in state.groups.values() {
            if !group.archived {
                owners.insert(group.id, group.owner);
                containers.push(group.id);
            }
        }
        for board in state.boards.values() {
            if board.standalone && !board.archived {
                owners.insert(board.board, board.owner);
                containers.push(board.board);
            }
        }
        containers.sort_unstable();
        containers.dedup();
        (containers, owners)
    };
    if containers.is_empty() {
        return Ok(Vec::new());
    }
    let tasks = env
        .core
        .store
        .reader()
        .tasks_page_filtered(&containers, None, None, ArchiveFilter::Exclude)
        .await?;
    let terminal: Vec<TaskView> = tasks
        .into_iter()
        .filter(|task| {
            matches!(task.state, TaskState::Completed | TaskState::Canceled)
                && task.archived_at.is_none()
                && owners.contains_key(&task.group)
        })
        .collect();
    if terminal.is_empty() {
        return Ok(Vec::new());
    }
    let mut thread_ids: Vec<Id> = terminal.iter().map(|task| task.thread).collect();
    thread_ids.sort_unstable();
    thread_ids.dedup();
    let threads: HashMap<Id, ThreadView> = env
        .core
        .store
        .reader()
        .threads_by_ids(&thread_ids)
        .await?
        .into_iter()
        .map(|snapshot| (snapshot.thread.id, snapshot.thread))
        .collect();
    let cutoff = archive_cutoff(env.core.expiry.clock().now());
    let mut candidates = Vec::new();
    for task in terminal {
        let Some(thread) = threads.get(&task.thread) else {
            continue;
        };
        if thread.chat != task.group || thread.archived_at.is_some() {
            continue;
        }
        let quiet_since = quiet_since(thread, &task);
        if quiet_since > cutoff {
            continue;
        }
        candidates.push(Candidate {
            task: task.task,
            chat: task.group,
            thread: task.thread,
            quiet_since,
        });
    }
    candidates.sort_unstable_by_key(|candidate| (candidate.quiet_since, candidate.task));
    Ok(candidates)
}

/// Runs one sweep against the Space's command plane.
pub(crate) async fn run_round(plane: &CommandPlane, limit: usize) -> RoundReport {
    let context = plane.dispatch_context(Id::new());
    run_round_in(&context.board_env(), limit).await
}

/// Runs one sweep through the supplied command environment.
pub(crate) async fn run_round_in(env: &BoardEnv<'_>, limit: usize) -> RoundReport {
    run_round_until(env, limit, || false).await
}

async fn run_round_until(
    env: &BoardEnv<'_>,
    limit: usize,
    should_stop: impl Fn() -> bool,
) -> RoundReport {
    let mut report = RoundReport::default();
    #[cfg(test)]
    if forced_unwritable(env.core.space_id) {
        return report;
    }
    match env.core.store.thread_archive_writable().await {
        Ok(true) => {}
        Ok(false) => return report,
        Err(StoreError::Closed | StoreError::AlreadyOwned | StoreError::WriterGone) => {
            report.stop = true;
            return report;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::archive",
                event = "archive.sweep.failed",
                error = %error,
                "cannot check Thread archive writability"
            );
            return report;
        }
    }
    let candidates = match due_candidates(env).await {
        Ok(candidates) => candidates,
        Err(StoreError::Closed | StoreError::AlreadyOwned | StoreError::WriterGone) => {
            report.stop = true;
            return report;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::archive",
                event = "archive.sweep.failed",
                error = %error,
                "cannot scan finished Tasks for archive"
            );
            return report;
        }
    };
    for candidate in candidates {
        if should_stop() {
            report.stop = true;
            break;
        }
        if report.archived >= limit {
            break;
        }
        let Candidate {
            task: candidate_task,
            chat,
            thread,
            ..
        } = candidate;
        let _group_lock = env.core.locks.groups().lock_many(&[chat]).await;
        let now = env.core.expiry.clock().now();
        let thread_view = match env.core.store.reader().thread(Some(chat), thread).await {
            Ok(Some(thread_view)) => thread_view,
            Ok(None) => {
                report.skipped += 1;
                continue;
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::archive",
                    event = "archive.candidate.failed",
                    chat = %chat,
                    thread = %thread,
                    error = %error,
                    "cannot re-read a Thread before archiving"
                );
                report.skipped += 1;
                continue;
            }
        };
        if thread_view.chat != chat || thread_view.archived_at.is_some() {
            report.skipped += 1;
            continue;
        }
        let task = match env.core.store.reader().task_for_thread(chat, thread).await {
            Ok(Some(task)) => task,
            Ok(None) => {
                report.skipped += 1;
                continue;
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::archive",
                    event = "archive.candidate.failed",
                    chat = %chat,
                    thread = %thread,
                    error = %error,
                    "cannot re-read a Task before archiving"
                );
                report.skipped += 1;
                continue;
            }
        };
        if task.task != candidate_task
            || task.archived_at.is_some()
            || !matches!(task.state, TaskState::Completed | TaskState::Canceled)
        {
            report.skipped += 1;
            continue;
        }
        let owner = {
            let state = match env.core.state.read() {
                Ok(state) => state,
                Err(_) => {
                    report.skipped += 1;
                    continue;
                }
            };
            if !state.is_threaded_container(chat) || state.container_archived(chat) {
                report.skipped += 1;
                continue;
            }
            let Some(owner) = state.container_owner(chat) else {
                report.skipped += 1;
                continue;
            };
            owner
        };
        if quiet_since(&thread_view, &task) > archive_cutoff(now) {
            report.skipped += 1;
            continue;
        }
        match crate::commands::archive_blocker(env, chat, thread, Some(&task)).await {
            Ok(Some(_reason)) => {
                report.skipped += 1;
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    target: "neha::archive",
                    event = "archive.candidate.failed",
                    chat = %chat,
                    thread = %thread,
                    error = %error,
                    "cannot check the archive guard for a Thread"
                );
                report.skipped += 1;
                continue;
            }
        }
        let data = match serde_json::to_value(ThreadArchived {
            chat,
            thread,
            archived: true,
            source: Some(ThreadArchiveSource::Auto),
        }) {
            Ok(data) => data,
            Err(error) => {
                tracing::warn!(
                    target: "neha::archive",
                    event = "archive.candidate.failed",
                    chat = %chat,
                    thread = %thread,
                    error = %error,
                    "cannot encode a Thread archive event"
                );
                report.skipped += 1;
                continue;
            }
        };
        let draft = EventDraft::new(EventKind::ThreadArchived, Author::User(owner), data);
        let seq = env.core.store.seq().as_i64();
        let command = Id::from_deterministic(
            u64::try_from(now.as_microseconds().max(0) / 1_000).unwrap_or(0),
            &[
                b"thread-archive-auto",
                chat.as_uuid().as_bytes(),
                thread.as_uuid().as_bytes(),
                &now.as_microseconds().to_le_bytes(),
                &seq.to_le_bytes(),
            ],
        );
        let fingerprint = format!(
            "thread-archive-auto:{chat}:{thread}:{}:{seq}",
            now.as_microseconds()
        );
        let request = AppendRequest::new(command, fingerprint, vec![draft])
            .with_at(now)
            .with_thread_read_clear(ThreadReadClear {
                conversation: chat,
                thread,
                read_seq: thread_view.last_activity_seq,
            });
        match env.core.store.append(request).await {
            Ok(appended) => {
                if appended.existing {
                    report.skipped += 1;
                    continue;
                }
                crate::commands::deferred_wake::reset_scope_core(env.core, chat, Some(thread))
                    .await;
                if let Some(worker) = env.computers.worker.map(AsRef::as_ref) {
                    worker.clear_deferred_wakes_for_thread(chat, thread);
                }
                report.archived += 1;
                if report.archived < limit {
                    tokio::time::sleep(WRITE_THROTTLE).await;
                }
            }
            Err(StoreError::UpgradeRequired { .. }) => return report,
            Err(StoreError::Closed | StoreError::AlreadyOwned | StoreError::WriterGone) => {
                report.stop = true;
                return report;
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::archive",
                    event = "archive.failed",
                    chat = %chat,
                    thread = %thread,
                    error = %error,
                    "cannot archive a finished Task's Thread"
                );
                report.skipped += 1;
            }
        }
    }
    report
}

/// Runs the startup sweep, then starts the hourly watcher.
pub(crate) async fn spawn(
    plane: Arc<CommandPlane>,
    stopping: broadcast::Receiver<()>,
) -> Result<JoinHandle<()>, String> {
    spawn_with_halt(plane, stopping, None).await
}

/// Runs the startup sweep behind a hosting stop gate, then the hourly watcher.
pub(crate) async fn spawn_with_halt(
    plane: Arc<CommandPlane>,
    mut stopping: broadcast::Receiver<()>,
    halt: Option<StartupHalt>,
) -> Result<JoinHandle<()>, String> {
    if startup_stopped(&plane, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    let report = crate::commands::command_root(async {
        if startup_stopped(&plane, halt.as_ref()) {
            return RoundReport::default();
        }
        let context = plane.dispatch_context(Id::new());
        run_round_until(&context.board_env(), MAX_ARCHIVES_PER_ROUND, || {
            startup_stopped(&plane, halt.as_ref())
        })
        .await
    })
    .await;
    if report.stop || startup_stopped(&plane, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    Ok(tokio::spawn(crate::commands::command_root(async move {
        let mut next = timestamp_after(plane.expiry.clock().now(), SWEEP_INTERVAL);
        loop {
            if startup_stopped(&plane, halt.as_ref()) {
                return;
            }
            let clock = plane.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                _ = clock.sleep_until(next) => {
                    if startup_stopped(&plane, halt.as_ref()) {
                        return;
                    }
                    let report = run_round(&plane, MAX_ARCHIVES_PER_ROUND).await;
                    if report.stop {
                        return;
                    }
                    next = timestamp_after(plane.expiry.clock().now(), SWEEP_INTERVAL);
                }
            }
        }
    })))
}
