//! Thread and Task archive commands.
//!
//! The Thread is the single archive carrier: archiving or restoring a Task
//! writes the same `ThreadArchived` event as archiving its Thread, and the
//! projection mirrors `archived_at` onto the bound Task atomically.

use super::*;
use crate::commands::append_request;
use neha::record::{ThreadArchiveSource, ThreadArchived};
use neha::seq::Seq;
use neha::surface::ArchiveFilter;
use neha_record::state::{ContainerKind, State, TaskView, ThreadView};
use neha_record::store::background::BackgroundProcessStatus;
use neha_record_sql::store::{AppendRequest, ProjectedStore, ThreadReadClear};
use neha_space_api::responses::{
    TaskArchiveCompletedResult, TaskArchiveResult, TaskArchiveSkip, ThreadArchiveResult,
};

/// Refuses schema-84 Thread archive writes while a PostgreSQL rolling upgrade
/// still has N-1 Pods (`min_reader_version < 83`).
pub(crate) async fn require_thread_archive_writable(
    store: &ProjectedStore,
) -> Result<(), ApiError> {
    if !store.thread_archive_writable().await.map_err(store_error)? {
        return Err(ApiError::unavailable(
            "this Space is mid-upgrade; finish migrate-schema --contract before archiving or restoring Threads",
        ));
    }
    Ok(())
}

fn container_archived_label(state: &State, chat: Id) -> &'static str {
    match state.container_kind(chat) {
        Some(ContainerKind::Group) => "the Group is archived",
        Some(ContainerKind::Board) => "the Board is archived",
        _ => "the container is archived",
    }
}

fn thread_archive_permission(
    state: &State,
    chat: Id,
    account: Id,
    thread: &ThreadView,
    bound_task: Option<&TaskView>,
    archived: bool,
) -> Result<(), ApiError> {
    if !state.is_threaded_container(chat) || !state.reads_container(chat, account) {
        return Err(ApiError::not_found("no such Thread"));
    }
    if state.container_archived(chat) {
        return Err(ApiError::conflict(container_archived_label(state, chat)));
    }
    let may_manage = state
        .container_role(chat, account)
        .is_some_and(|role| role.includes(GroupRole::Manage));
    let may_post = state
        .container_role(chat, account)
        .is_some_and(|role| role.includes(GroupRole::Post) || role.includes(GroupRole::Manage));
    if archived {
        let owner_or_author = match bound_task {
            Some(task) => task.owner == account,
            None => matches!(thread.author, Author::User(id) if id == account),
        };
        let allowed = may_manage || (may_post && owner_or_author);
        if !allowed {
            return Err(ApiError::forbidden(
                "only the Task owner, the Thread initiator, or a manager archives it",
            ));
        }
    } else if !may_post && !may_manage {
        return Err(ApiError::forbidden(
            "only a member who may post restores an archived Thread",
        ));
    }
    Ok(())
}

/// Returns the D2 guard that keeps a Thread active, when one applies.
pub(crate) async fn archive_blocker(
    context: &BoardEnv<'_>,
    chat: Id,
    thread: Id,
    bound_task: Option<&TaskView>,
) -> Result<Option<String>, ApiError> {
    if let Some(task) = bound_task
        && !matches!(task.state, TaskState::Completed | TaskState::Canceled)
    {
        return Ok(Some(
            "only a completed or canceled Task can be archived".to_owned(),
        ));
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(run) = state.runs.values().find(|run| {
            run.chat == chat
                && run.thread_id.unwrap_or(run.message) == thread
                && run.status.is_active()
        }) {
            return Ok(Some(
                if run.subagent.is_some() {
                    "the Thread has an active Subagent"
                } else {
                    "the Thread has an active Run"
                }
                .to_owned(),
            ));
        }
    }
    let pending_wakes = context
        .core
        .store
        .deferred_wakes()
        .pending_deferred_wakes_for_scope(chat, Some(thread))
        .await
        .map_err(store_error)?;
    if !pending_wakes.is_empty() {
        return Ok(Some("the Thread has a pending deferred wake".to_owned()));
    }

    let approvals = context
        .core
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_err(store_error)?;
    if !approvals.is_empty() {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        for approval in approvals {
            let same_thread = approval.thread == Some(thread)
                || state
                    .runs
                    .get(&approval.run)
                    .is_some_and(|run| run.thread_id.unwrap_or(run.message) == thread);
            if same_thread {
                return Ok(Some("the Thread has a pending Approval".to_owned()));
            }
        }
    }

    let vault_requests = context
        .core
        .store
        .reader()
        .pending_vault_requests(None, Some(chat), false)
        .await
        .map_err(store_error)?;
    if !vault_requests.is_empty() {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        for request in vault_requests {
            let same_thread = state
                .runs
                .get(&request.run)
                .is_some_and(|run| run.thread_id.unwrap_or(run.message) == thread);
            if same_thread {
                return Ok(Some(
                    "the Thread has a pending credential request".to_owned(),
                ));
            }
        }
    }

    let pending_questions: Vec<(Id, Id)> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .questions
            .values()
            .filter(|question| question.pending() && question.chat == chat)
            .filter(|question| {
                state
                    .runs
                    .get(&question.run)
                    .is_some_and(|run| run.thread_id.unwrap_or(run.message) == thread)
            })
            .map(|question| (question.message, question.run))
            .collect()
    };
    if !pending_questions.is_empty() {
        return Ok(Some("the Thread has a pending Question".to_owned()));
    }
    // A Question card whose Run has already left Hot state still names a
    // Message; inspect those few cards directly.
    let terminal_questions: Vec<Id> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .questions
            .values()
            .filter(|question| question.pending() && question.chat == chat)
            .filter(|question| !state.runs.contains_key(&question.run))
            .map(|question| question.message)
            .collect()
    };
    for message in terminal_questions {
        if let Some(view) = context
            .core
            .store
            .reader()
            .message_by_id(message)
            .await
            .map_err(store_error)?
            && view.thread_id.unwrap_or(view.id) == thread
        {
            return Ok(Some("the Thread has a pending Question".to_owned()));
        }
    }

    let processes = context
        .core
        .store
        .backend()
        .background_processes_for_chat(chat)
        .await
        .map_err(store_error)?;
    if processes.iter().any(|row| {
        row.status == BackgroundProcessStatus::Running
            && row.notify_on_exit
            && row.chat_id == chat
            && row.thread_id.unwrap_or(row.origin_message_id) == thread
    }) {
        return Ok(Some(
            "the Thread has a running background process".to_owned(),
        ));
    }
    Ok(None)
}

struct PreparedArchive {
    changed: bool,
    read_seq: Seq,
}

async fn prepare_archive(
    context: &BoardEnv<'_>,
    account: &Account,
    chat: Id,
    thread: Id,
    archived: bool,
) -> Result<PreparedArchive, ApiError> {
    let thread_view = context
        .core
        .store
        .reader()
        .thread(Some(chat), thread)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Thread"))?;
    let bound_task = context
        .core
        .store
        .reader()
        .task_for_thread(chat, thread)
        .await
        .map_err(store_error)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        thread_archive_permission(
            &state,
            chat,
            account.id,
            &thread_view,
            bound_task.as_ref(),
            archived,
        )?;
    }
    let current = thread_view.archived_at.is_some();
    if current == archived {
        return Ok(PreparedArchive {
            changed: false,
            read_seq: thread_view.last_activity_seq,
        });
    }
    if archived
        && let Some(reason) = archive_blocker(context, chat, thread, bound_task.as_ref()).await?
    {
        return Err(ApiError::conflict(reason));
    }
    Ok(PreparedArchive {
        changed: true,
        read_seq: thread_view.last_activity_seq,
    })
}

struct ThreadArchiveWrite {
    chat: Id,
    thread: Id,
    archived: bool,
    result: Value,
    read_seq: Seq,
}

async fn append_thread_archived(
    context: &BoardEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    write: ThreadArchiveWrite,
) -> Result<Outcome, ApiError> {
    let ThreadArchiveWrite {
        chat,
        thread,
        archived,
        result,
        read_seq,
    } = write;
    let draft = EventDraft::new(
        EventKind::ThreadArchived,
        Author::User(account.id),
        serde_json::to_value(ThreadArchived {
            chat,
            thread,
            archived,
            source: Some(ThreadArchiveSource::Manual),
        })
        .map_err(json_error)?,
    );
    let mut request = AppendRequest::new(command_id, fingerprint, vec![draft])
        .with_actor(account.id)
        .with_result(result.clone());
    if archived {
        request = request.with_thread_read_clear(ThreadReadClear {
            conversation: chat,
            thread,
            read_seq,
        });
    }
    let appended = append_request(context.core.store, request).await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    if archived && let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
        worker.clear_deferred_wakes_for_thread(chat, thread);
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(crate) async fn thread_archive(
    context: &BoardEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    chat: Id,
    thread: Id,
    archived: bool,
) -> Result<Outcome, ApiError> {
    require_thread_archive_writable(context.core.store).await?;
    let _group_lock = context.core.locks.groups().lock_many(&[chat]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let prepared = prepare_archive(context, account, chat, thread, archived).await?;
    let result = serde_json::to_value(ThreadArchiveResult {
        chat,
        thread,
        archived,
    })
    .map_err(json_error)?;
    if !prepared.changed {
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    append_thread_archived(
        context,
        account,
        command_id,
        fingerprint,
        ThreadArchiveWrite {
            chat,
            thread,
            archived,
            result,
            read_seq: prepared.read_seq,
        },
    )
    .await
}

pub(crate) async fn task_archive(
    context: &BoardEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task: Id,
    archived: bool,
) -> Result<Outcome, ApiError> {
    require_thread_archive_writable(context.core.store).await?;
    let view = load_task(context.core.store, task).await?;
    let chat = view.group;
    let _group_lock = context.core.locks.groups().lock_many(&[chat]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = load_task(context.core.store, task).await?;
    if view.group != chat {
        return Err(ApiError::conflict("the Task moved while archiving"));
    }
    let prepared = prepare_archive(context, account, chat, view.thread, archived).await?;
    let result = serde_json::to_value(TaskArchiveResult { task, archived }).map_err(json_error)?;
    if !prepared.changed {
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    append_thread_archived(
        context,
        account,
        command_id,
        fingerprint,
        ThreadArchiveWrite {
            chat,
            thread: view.thread,
            archived,
            result,
            read_seq: prepared.read_seq,
        },
    )
    .await
}

pub(crate) async fn task_archive_completed(
    context: &BoardEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    chat: Id,
) -> Result<Outcome, ApiError> {
    require_thread_archive_writable(context.core.store).await?;
    let _group_lock = context.core.locks.groups().lock_many(&[chat]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.is_threaded_container(chat) || !state.reads_container(chat, account.id) {
            return Err(ApiError::not_found("no such Group or Board"));
        }
        if state.container_archived(chat) {
            return Err(ApiError::conflict(container_archived_label(&state, chat)));
        }
        if !state
            .container_role(chat, account.id)
            .is_some_and(|role| role.includes(GroupRole::Manage))
        {
            return Err(ApiError::forbidden(
                "only a manager archives completed Tasks",
            ));
        }
    }
    let tasks = context
        .core
        .store
        .reader()
        .tasks_page_filtered(&[chat], None, None, ArchiveFilter::Exclude)
        .await
        .map_err(store_error)?;
    let mut drafts = Vec::new();
    let mut clears = Vec::new();
    let mut archived_ids = Vec::new();
    let mut archived_threads = Vec::new();
    let mut skipped = Vec::new();
    for task in tasks {
        if task.state != TaskState::Completed {
            continue;
        }
        let Some(thread_view) = context
            .core
            .store
            .reader()
            .thread(Some(chat), task.thread)
            .await
            .map_err(store_error)?
        else {
            skipped.push(TaskArchiveSkip {
                task: task.task,
                reason: "the Thread does not exist".to_owned(),
            });
            continue;
        };
        if thread_view.archived_at.is_some() {
            skipped.push(TaskArchiveSkip {
                task: task.task,
                reason: "the Thread is already archived".to_owned(),
            });
            continue;
        }
        if let Some(reason) = archive_blocker(context, chat, task.thread, Some(&task)).await? {
            skipped.push(TaskArchiveSkip {
                task: task.task,
                reason,
            });
            continue;
        }
        let draft = EventDraft::new(
            EventKind::ThreadArchived,
            Author::User(account.id),
            serde_json::to_value(ThreadArchived {
                chat,
                thread: task.thread,
                archived: true,
                source: Some(ThreadArchiveSource::Manual),
            })
            .map_err(json_error)?,
        );
        drafts.push(draft);
        clears.push(ThreadReadClear {
            conversation: chat,
            thread: task.thread,
            read_seq: thread_view.last_activity_seq,
        });
        archived_ids.push(task.task);
        archived_threads.push(task.thread);
    }
    let result = serde_json::to_value(TaskArchiveCompletedResult {
        chat,
        archived: archived_ids,
        skipped,
    })
    .map_err(json_error)?;
    if drafts.is_empty() {
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let mut request = AppendRequest::new(command_id, fingerprint, drafts)
        .with_actor(account.id)
        .with_result(result.clone());
    for clear in clears {
        request = request.with_thread_read_clear(clear);
    }
    let appended = append_request(context.core.store, request).await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
        for thread in archived_threads {
            worker.clear_deferred_wakes_for_thread(chat, thread);
        }
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
