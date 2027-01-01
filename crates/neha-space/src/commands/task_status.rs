//! Read-time Task Status hydration, permission pruning, and the read-only
//! `task_status_refresh` command.
//!
//! `hydrate_task_status_targets` is the one authoritative batch hydrator used
//! by `chat_read`, `conversation_read`, and `task_status_refresh`. It reads
//! every requested Task, Thread, and running background process in bounded
//! batch queries (zero N+1), checks the viewer's container permission once,
//! and overlays live state onto persisted Task Status Cards without ever
//! writing to the events table.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    Author, GroupRole, RunStatus, TASK_CARD_KIND, TASK_DETAIL_CARD_KIND, TASK_LIST_CARD_KIND,
    TaskCardReference, TaskDetailCardInput, TaskListCardInput, TaskListCardItemKind, TaskState,
};
use neha::surface::{
    LiveActivity, MAX_TASK_STATUS_REFRESH_TARGETS, TaskStatusEntryHydration, TaskStatusHydration,
    TaskStatusRefreshResult, TaskStatusTargetKind, TaskStatusThreadTarget, TaskStatusWaitPointer,
    WaitingKind,
};
use neha::time::Timestamp;
use neha_record::state::waits::{ActiveWait, WaitSlots};
use neha_record::state::{
    ChatStatus, MessageView, State, StateAccess, StateRef, TaskView, derive_live_activity,
};
use neha_record::store::background::BackgroundProcessStatus;
use neha_record::store::read::ThreadSnapshot;
use neha_record_sql::store::ProjectedStore;
use serde_json::{Value, json};

use crate::commands::{Core, Outcome, store_error};
use crate::error::ApiError;
use crate::identity::Account;

/// The deduplicated hydration targets of one read.
#[derive(Clone, Debug, Default)]
pub(crate) struct TaskStatusTargets {
    /// Task identifiers, in first-seen order.
    pub tasks: Vec<Id>,
    /// `(group, thread)` pairs, in first-seen order.
    pub threads: Vec<(Id, Id)>,
}

/// One hydration result key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TaskStatusTargetKey {
    /// A tracked Task.
    Task(Id),
    /// A plain Thread target.
    Thread { group: Id, thread: Id },
}

/// One selected pending native wait in a Thread.
#[derive(Clone, Debug)]
pub(crate) struct WaitDescriptor {
    run_id: Id,
    kind: WaitingKind,
    id: Id,
    question_text: Option<String>,
    control_text: Option<String>,
}

/// One readable target's State-derived metadata, captured under one lock.
struct TargetMeta {
    key: TaskStatusTargetKey,
    task: Option<TaskView>,
    thread: Option<ThreadSnapshot>,
    group_name: String,
    group_bot_count: u32,
    assignee: Option<(Id, Option<String>)>,
    state_reason: Option<String>,
    waiting_on_title: Option<String>,
    waiting_on_count: Option<u32>,
    no_replies_yet: Option<bool>,
    wait: Option<WaitDescriptor>,
    signals: Option<neha_record::state::ThreadRunSignals>,
    projected_status: ChatStatus,
    has_deferred_wake: bool,
}

/// Hydrates the requested Task and Thread targets in batched queries.
///
/// Unreadable, deleted, and mismatched targets are omitted uniformly.
pub(crate) async fn hydrate_task_status_targets(
    store: &ProjectedStore,
    state: StateRef<'_>,
    account: Id,
    targets: &TaskStatusTargets,
) -> Result<HashMap<TaskStatusTargetKey, TaskStatusEntryHydration>, ApiError> {
    let mut task_ids = Vec::new();
    for task in &targets.tasks {
        if !task_ids.contains(task) {
            task_ids.push(*task);
        }
    }
    let mut thread_targets: Vec<(Id, Id)> = Vec::new();
    for (group, thread) in &targets.threads {
        if !thread_targets.contains(&(*group, *thread)) {
            thread_targets.push((*group, *thread));
        }
    }
    if task_ids.is_empty() && thread_targets.is_empty() {
        return Ok(HashMap::new());
    }

    let task_map = store
        .reader()
        .tasks_by_ids(&task_ids)
        .await
        .map_err(store_error)?;

    let mut need_ids: Vec<Id> = Vec::new();
    for task in task_map.values() {
        if task.state == TaskState::Waiting {
            for need in &task.needs {
                if !need_ids.contains(need) {
                    need_ids.push(*need);
                }
            }
        }
    }
    let need_tasks = store
        .reader()
        .tasks_by_ids(&need_ids)
        .await
        .map_err(store_error)?;

    let mut thread_ids: Vec<Id> = Vec::new();
    for task in task_map.values() {
        if !thread_ids.contains(&task.thread) {
            thread_ids.push(task.thread);
        }
    }
    for task in need_tasks.values() {
        if !thread_ids.contains(&task.thread) {
            thread_ids.push(task.thread);
        }
    }
    for (_, thread) in &thread_targets {
        if !thread_ids.contains(thread) {
            thread_ids.push(*thread);
        }
    }
    let thread_map: HashMap<Id, ThreadSnapshot> = store
        .reader()
        .threads_by_ids(&thread_ids)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|snapshot| (snapshot.thread.id, snapshot))
        .collect();

    let mut waiting_on: HashMap<Id, (Option<String>, Option<u32>)> = HashMap::new();
    for task in task_map.values() {
        if task.state != TaskState::Waiting {
            continue;
        }
        let mut count = 0u32;
        let mut title: Option<String> = None;
        for need_id in &task.needs {
            let complete = need_tasks
                .get(need_id)
                .is_some_and(|need| need.state == TaskState::Completed);
            if complete {
                continue;
            }
            count = count.saturating_add(1);
            if title.is_none() {
                let raw = need_tasks
                    .get(need_id)
                    .and_then(|need| {
                        need.title
                            .clone()
                            .filter(|title| !title.trim().is_empty())
                            .or_else(|| {
                                thread_map
                                    .get(&need.thread)
                                    .map(|snapshot| snapshot.thread.preview.clone())
                            })
                    })
                    .unwrap_or_else(|| "Task".to_owned());
                title = Some(clean_text(&raw, 120, "Task"));
            }
        }
        waiting_on.insert(task.task, (title, Some(count)));
    }

    let now = Timestamp::now();
    let pending_wakes = store
        .deferred_wakes()
        .pending_deferred_wakes_all()
        .await
        .map_err(store_error)?;
    let mut pending_wake_scopes: HashSet<(Id, Option<Id>)> = HashSet::new();
    let mut next_wake_at_by_scope: HashMap<(Id, Option<Id>), Timestamp> = HashMap::new();
    for row in pending_wakes {
        let scope = (row.chat_id, row.thread_id);
        pending_wake_scopes.insert(scope);
        if let Some(due_at) = row.due_at.filter(|due| *due > now) {
            next_wake_at_by_scope
                .entry(scope)
                .and_modify(|current| {
                    if due_at.as_microseconds() < current.as_microseconds() {
                        *current = due_at;
                    }
                })
                .or_insert(due_at);
        }
    }
    let active_summons =
        crate::commands::attention::active_summons_for_account(store, state, account).await?;
    let mut metas: Vec<TargetMeta> = Vec::new();
    let mut readable_groups: HashSet<Id> = HashSet::new();
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let mut readable_task_groups = HashSet::new();
        for task in task_map.values() {
            if state.reads_container(task.group, account) {
                readable_task_groups.insert(task.group);
            }
        }
        let mut readable_thread_groups = HashSet::new();
        for (group, thread) in &thread_targets {
            if state.reads_container(*group, account)
                && thread_map
                    .get(thread)
                    .is_some_and(|snapshot| snapshot.thread.chat == *group)
            {
                readable_thread_groups.insert(*group);
            }
        }
        readable_groups.extend(readable_task_groups.iter().copied());
        readable_groups.extend(readable_thread_groups.iter().copied());
        let signals = state.thread_run_signals_for_chats(&readable_groups);

        for task_id in &task_ids {
            let Some(task) = task_map.get(task_id) else {
                continue;
            };
            if !readable_task_groups.contains(&task.group) {
                continue;
            }
            let thread = thread_map.get(&task.thread).cloned();
            let (group_name, group_bot_count) = container_meta(&state, task.group, account);
            let terminal = is_terminal_state(task.state);
            let assignee = if terminal {
                None
            } else {
                task.claimed_by
                    .or(task.assignee)
                    .map(|bot| (bot, state.bots.get(&bot).map(|view| view.name.clone())))
            };
            let state_reason = task
                .state_reason
                .as_deref()
                .map(|raw| clean_text(raw, 80, ""))
                .filter(|text| !text.is_empty());
            let (waiting_on_title, waiting_on_count) =
                waiting_on.get(task_id).cloned().unwrap_or((None, None));
            let wait = thread_active_wait(&state, task.group, task.thread, account);
            let projected_status = thread
                .as_ref()
                .map(|snapshot| snapshot.status)
                .unwrap_or(ChatStatus::Idle);
            metas.push(TargetMeta {
                key: TaskStatusTargetKey::Task(*task_id),
                task: Some(task.clone()),
                thread,
                group_name,
                group_bot_count,
                assignee,
                state_reason,
                waiting_on_title,
                waiting_on_count,
                no_replies_yet: None,
                wait,
                signals: signals.get(&(task.group, task.thread)).copied(),
                projected_status,
                has_deferred_wake: pending_wake_scopes.contains(&(task.group, Some(task.thread))),
            });
        }

        for (group, thread_id) in &thread_targets {
            if !readable_thread_groups.contains(group) {
                continue;
            }
            let Some(snapshot) = thread_map.get(thread_id) else {
                continue;
            };
            let (group_name, group_bot_count) = container_meta(&state, *group, account);
            let wait = thread_active_wait(&state, *group, *thread_id, account);
            metas.push(TargetMeta {
                key: TaskStatusTargetKey::Thread {
                    group: *group,
                    thread: *thread_id,
                },
                task: None,
                thread: Some(snapshot.clone()),
                group_name,
                group_bot_count,
                assignee: None,
                state_reason: None,
                waiting_on_title: None,
                waiting_on_count: None,
                no_replies_yet: Some(thread_has_no_bot_reply(snapshot)),
                wait,
                signals: signals.get(&(*group, *thread_id)).copied(),
                projected_status: snapshot.status,
                has_deferred_wake: pending_wake_scopes.contains(&(*group, Some(*thread_id))),
            });
        }
    }

    let mut group_ids: Vec<Id> = readable_groups.iter().copied().collect();
    group_ids.sort_unstable();
    let processes = store
        .processes()
        .background_processes_for_chats(&group_ids)
        .await
        .map_err(store_error)?;
    let mut bg_counts: HashMap<(Id, Id), usize> = HashMap::new();
    for row in processes {
        if row.status == BackgroundProcessStatus::Running
            && let Some(thread) = row.thread_id
        {
            *bg_counts.entry((row.chat_id, thread)).or_insert(0) += 1;
        }
    }

    let waiting_runs: Vec<Id> = metas
        .iter()
        .filter_map(|meta| meta.wait.as_ref().map(|wait| wait.run_id))
        .collect();
    let approvals = if waiting_runs.is_empty() {
        HashMap::new()
    } else {
        store
            .reader()
            .latest_approvals_for_runs(&waiting_runs)
            .await
            .map_err(store_error)?
    };
    let vault_requests = if waiting_runs.is_empty() {
        HashMap::new()
    } else {
        store
            .reader()
            .vault_requests_for_runs(&waiting_runs)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|request| (request.request, request))
            .collect()
    };

    let mut hydrated = HashMap::with_capacity(metas.len());
    for meta in metas {
        let thread_id = meta
            .task
            .as_ref()
            .map(|task| task.thread)
            .or_else(|| meta.thread.as_ref().map(|snapshot| snapshot.thread.id));
        let group_id = meta
            .task
            .as_ref()
            .map(|task| task.group)
            .or_else(|| meta.thread.as_ref().map(|snapshot| snapshot.thread.chat));
        let (Some(thread_id), Some(group_id)) = (thread_id, group_id) else {
            continue;
        };
        let bg = bg_counts.get(&(group_id, thread_id)).copied().unwrap_or(0);
        // A viewer with no visible wait in this Thread must never be told the
        // Thread is waiting for them. Downgrade the unfiltered signals and
        // status to the remaining running/background/deferred-wake evidence.
        let signals = if meta.wait.is_none() {
            meta.signals.map(|mut signals| {
                signals.waiting = false;
                signals.waiting_kind = None;
                signals
            })
        } else {
            meta.signals
        };
        let projected_status =
            if meta.wait.is_none() && meta.projected_status == ChatStatus::Waiting {
                ChatStatus::Idle
            } else {
                meta.projected_status
            };
        let (activity, _) =
            derive_live_activity(signals, projected_status, bg, meta.has_deferred_wake);
        let active_wait = if activity == LiveActivity::Waiting {
            meta.wait.as_ref().map(|wait| {
                let raw = match wait.kind {
                    WaitingKind::Approval => approval_wait_summary(
                        approvals
                            .get(&wait.run_id)
                            .filter(|approval| approval.approval == wait.id),
                    ),
                    WaitingKind::Credential => vault_requests
                        .get(&wait.id)
                        .map(|request| {
                            if request.label.trim().is_empty() {
                                request.purpose.clone()
                            } else {
                                request.label.clone()
                            }
                        })
                        .unwrap_or_else(|| "Credential request".to_owned()),
                    WaitingKind::Question => wait
                        .question_text
                        .clone()
                        .unwrap_or_else(|| "Question".to_owned()),
                    WaitingKind::Control => wait
                        .control_text
                        .clone()
                        .unwrap_or_else(|| "Control request".to_owned()),
                };
                let fallback = match wait.kind {
                    WaitingKind::Approval => "Approval",
                    WaitingKind::Credential => "Credential request",
                    WaitingKind::Question => "Question",
                    WaitingKind::Control => "Control request",
                };
                TaskStatusWaitPointer {
                    id: wait.id,
                    kind: wait.kind,
                    summary: clean_text(&raw, 80, fallback),
                }
            })
        } else {
            None
        };
        let last_activity = meta
            .thread
            .as_ref()
            .map(|snapshot| snapshot.thread.last_activity);
        let (kind, task, title) = match &meta.task {
            Some(task) => {
                let raw = task
                    .title
                    .as_deref()
                    .filter(|title| !title.trim().is_empty())
                    .or_else(|| {
                        meta.thread
                            .as_ref()
                            .map(|snapshot| snapshot.thread.preview.as_str())
                    })
                    .unwrap_or("");
                (
                    TaskStatusTargetKind::Task,
                    Some(task.task),
                    clean_text(raw, 120, "Task"),
                )
            }
            None => {
                let raw = meta
                    .thread
                    .as_ref()
                    .map(|snapshot| snapshot.thread.preview.as_str())
                    .unwrap_or("");
                (
                    TaskStatusTargetKind::Thread,
                    None,
                    clean_text(raw, 120, "Thread"),
                )
            }
        };
        let task_id = meta.task.as_ref().map(|task| task.task);
        let archived = meta
            .task
            .as_ref()
            .is_some_and(|task| task.archived_at.is_some());
        let next_wake_at = next_wake_at_by_scope
            .get(&(group_id, Some(thread_id)))
            .copied();
        let summon_reason = if activity == LiveActivity::Idle && active_wait.is_none() {
            active_summons
                .iter()
                .filter(|summon| {
                    summon.kind.is_some()
                        && summon.conversation == group_id
                        && (summon.thread == Some(thread_id)
                            || task_id.is_some_and(|task| summon.tasks.contains(&task)))
                })
                .max_by_key(|summon| (summon.created_at, summon.seq))
                .map(|summon| clean_text(&summon.reason, 80, ""))
                .filter(|reason| !reason.is_empty())
        } else {
            None
        };
        let has_active_summon = summon_reason.is_some();
        let state_reason = if has_active_summon {
            summon_reason
        } else {
            meta.state_reason
        };
        let entry = TaskStatusEntryHydration {
            kind,
            task,
            group: group_id,
            thread: thread_id,
            title,
            group_name: meta.group_name,
            group_bot_count: meta.group_bot_count,
            state: meta.task.as_ref().map(|task| task.state),
            activity,
            active_wait,
            last_activity,
            state_reason,
            waiting_on_title: meta.waiting_on_title,
            waiting_on_count: meta.waiting_on_count,
            assignee_id: meta.assignee.as_ref().map(|(id, _)| *id),
            assignee_name: meta.assignee.as_ref().and_then(|(_, name)| name.clone()),
            no_replies_yet: meta.no_replies_yet,
            archived,
            next_wake_at,
            has_active_summon,
        };
        hydrated.insert(meta.key, entry);
    }
    Ok(hydrated)
}

fn clean_text(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned = neha::entity_ref::sanitize_display_text(raw, max_chars);
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

pub(crate) fn approval_wait_summary(approval: Option<&neha_record::state::ApprovalView>) -> String {
    let raw = approval
        .map(|approval| {
            neha_record::approval_text::hidden_approval_summary(
                &approval.tool,
                &approval.arguments,
                approval
                    .path_style
                    .unwrap_or(neha::folder::PathStyle::Posix),
            )
        })
        .unwrap_or_default();
    clean_text(&raw, 80, "Approval")
}

fn is_terminal_state(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Completed | TaskState::Failed | TaskState::Canceled
    )
}

fn container_meta(state: &State, container: Id, account: Id) -> (String, u32) {
    let name = state
        .groups
        .get(&container)
        .map(|group| group.name.clone())
        .or_else(|| state.boards.get(&container).map(|board| board.name.clone()))
        .unwrap_or_default();
    let bots = state
        .bots
        .values()
        .filter(|bot| {
            state
                .bot_container_role(container, bot.id)
                .is_some_and(|role| role.includes(GroupRole::Post))
                && state.can_use_bot(bot.id, account).is_some()
        })
        .count();
    (
        clean_text(&name, 120, ""),
        u32::try_from(bots).unwrap_or(u32::MAX),
    )
}

/// The wait a Thread holds that `account` may answer: another member's Vault
/// request and a control request refused for `account` are not theirs to see.
/// Shared with the `task_list` bucket so both stay under one visibility rule.
pub(crate) fn thread_active_wait(
    state: &State,
    group: Id,
    thread: Id,
    account: Id,
) -> Option<WaitDescriptor> {
    let mut best: Option<(WaitingKind, neha::seq::Seq, Id, WaitDescriptor)> = None;
    for run in state.runs.values() {
        if run.chat != group
            || run.quiet
            || run.status != RunStatus::Waiting
            || state.run_thread(run) != thread
        {
            continue;
        }
        let Some(wait) = run.active_wait() else {
            continue;
        };
        let (kind, id, question_text, control_text) = match wait {
            ActiveWait::Approval(id) => (WaitingKind::Approval, id, None, None),
            ActiveWait::VaultRequest(id) => {
                if run.acting != account {
                    continue;
                }
                (WaitingKind::Credential, id, None, None)
            }
            ActiveWait::Question(id) => (
                WaitingKind::Question,
                id,
                state
                    .questions
                    .get(&id)
                    .map(|question| question.input.text.clone()),
                None,
            ),
            ActiveWait::Screen(wait) => {
                if state.control_request_refusal(run, account).is_some() {
                    continue;
                }
                (
                    WaitingKind::Control,
                    wait.request.unwrap_or(run.id),
                    None,
                    wait.text.clone(),
                )
            }
        };
        let candidate = WaitDescriptor {
            run_id: run.id,
            kind,
            id,
            question_text,
            control_text,
        };
        let key = (kind, run.seq, run.id);
        if best
            .as_ref()
            .is_none_or(|(best_kind, best_seq, best_id, _)| key < (*best_kind, *best_seq, *best_id))
        {
            best = Some((kind, run.seq, run.id, candidate));
        }
    }
    best.map(|(_, _, _, descriptor)| descriptor)
}

fn thread_has_no_bot_reply(snapshot: &ThreadSnapshot) -> bool {
    !matches!(snapshot.thread.author, Author::Bot(_))
        && !snapshot
            .thread
            .participants
            .iter()
            .any(|author| matches!(author, Author::Bot(_)))
}

/// Derives one Thread's live execution activity with bounded reads.
pub(crate) async fn thread_activity(
    store: &ProjectedStore,
    state: StateRef<'_>,
    group: Id,
    thread: Id,
) -> Result<LiveActivity, ApiError> {
    let snapshot = store
        .reader()
        .threads_by_ids(&[thread])
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|snapshot| snapshot.thread.chat == group);
    let processes = store
        .processes()
        .background_processes_for_chat(group)
        .await
        .map_err(store_error)?;
    let bg = processes
        .iter()
        .filter(|row| {
            row.status == BackgroundProcessStatus::Running && row.thread_id == Some(thread)
        })
        .count();
    let signals = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state.chat_thread_run_signals(group).get(&thread).copied()
    };
    let status = snapshot
        .map(|snapshot| snapshot.status)
        .unwrap_or(ChatStatus::Idle);
    let has_deferred_wake = !store
        .deferred_wakes()
        .pending_deferred_wakes_for_scope(group, Some(thread))
        .await
        .map_err(store_error)?
        .is_empty();
    Ok(derive_live_activity(signals, status, bg, has_deferred_wake).0)
}

/// Overlays live Task Status hydration onto one page of Messages and prunes
/// unreadable `task_list` entries from both the Card input and the hydration.
pub(crate) async fn enrich_task_status_cards(
    store: &ProjectedStore,
    state: StateRef<'_>,
    account: Id,
    messages: &mut [MessageView],
) -> Result<(), ApiError> {
    let mut targets = TaskStatusTargets::default();
    for message in messages.iter() {
        let Some(card) = message.card.as_ref() else {
            continue;
        };
        let Some(input) = card.input.as_ref() else {
            continue;
        };
        match card.kind.as_str() {
            TASK_CARD_KIND => {
                if let Ok(reference) = TaskCardReference::from_json_value(input)
                    && !targets.tasks.contains(&reference.task)
                {
                    targets.tasks.push(reference.task);
                }
            }
            TASK_LIST_CARD_KIND => {
                if let Ok(list) = TaskListCardInput::from_json_value(input) {
                    for item in list.items {
                        match item.kind {
                            TaskListCardItemKind::Task => {
                                if let Some(task) = item.task
                                    && !targets.tasks.contains(&task)
                                {
                                    targets.tasks.push(task);
                                }
                            }
                            TaskListCardItemKind::Thread => {
                                if !targets.threads.contains(&(item.group, item.thread)) {
                                    targets.threads.push((item.group, item.thread));
                                }
                            }
                        }
                    }
                }
            }
            TASK_DETAIL_CARD_KIND => {
                if let Ok(detail) = TaskDetailCardInput::from_json_value(input)
                    && !targets.tasks.contains(&detail.task)
                {
                    targets.tasks.push(detail.task);
                }
            }
            _ => {}
        }
    }
    if targets.tasks.is_empty() && targets.threads.is_empty() {
        return Ok(());
    }
    let hydrated = hydrate_task_status_targets(store, state, account, &targets).await?;

    for message in messages.iter_mut() {
        let Some(card) = message.card.as_mut() else {
            continue;
        };
        let Some(input) = card.input.as_ref() else {
            continue;
        };
        match card.kind.as_str() {
            TASK_CARD_KIND => {
                let Ok(reference) = TaskCardReference::from_json_value(input) else {
                    continue;
                };
                let Some(entry) = hydrated
                    .get(&TaskStatusTargetKey::Task(reference.task))
                    .cloned()
                else {
                    message.task_status = None;
                    continue;
                };
                if let Some(object) = card
                    .input
                    .as_mut()
                    .and_then(serde_json::Value::as_object_mut)
                {
                    if let Some(state) = entry.state {
                        object.insert("state".to_owned(), json!(state));
                    }
                    if neha::record::validate_task_title(Some(&entry.title), false).is_ok() {
                        object.insert("title".to_owned(), json!(entry.title));
                    }
                }
                message.task_status = Some(TaskStatusHydration {
                    items: vec![entry],
                    hidden: false,
                });
            }
            TASK_LIST_CARD_KIND => {
                let Ok(list) = TaskListCardInput::from_json_value(input) else {
                    continue;
                };
                let raw_items = card
                    .input
                    .as_ref()
                    .and_then(|value| value.get("items"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut kept_items = Vec::with_capacity(list.items.len());
                let mut kept_entries = Vec::with_capacity(list.items.len());
                for (index, item) in list.items.iter().enumerate() {
                    let key = match item.kind {
                        TaskListCardItemKind::Task => item.task.map(TaskStatusTargetKey::Task),
                        TaskListCardItemKind::Thread => Some(TaskStatusTargetKey::Thread {
                            group: item.group,
                            thread: item.thread,
                        }),
                    };
                    let Some(key) = key else {
                        continue;
                    };
                    let Some(entry) = hydrated.get(&key).cloned() else {
                        continue;
                    };
                    if let Some(raw) = raw_items.get(index) {
                        kept_items.push(raw.clone());
                    }
                    kept_entries.push(entry);
                }
                let pruned = kept_entries.len() < list.items.len();
                if kept_items.is_empty() {
                    if let Some(object) = card
                        .input
                        .as_mut()
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        object.insert("items".to_owned(), json!([]));
                        object.remove("total_count");
                    }
                    message.task_status = Some(TaskStatusHydration {
                        items: Vec::new(),
                        hidden: true,
                    });
                } else {
                    if let Some(object) = card
                        .input
                        .as_mut()
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        object.insert("items".to_owned(), Value::Array(kept_items));
                        if pruned {
                            object.remove("total_count");
                        }
                    }
                    message.task_status = Some(TaskStatusHydration {
                        items: kept_entries,
                        hidden: false,
                    });
                }
            }
            TASK_DETAIL_CARD_KIND => {
                let Ok(detail) = TaskDetailCardInput::from_json_value(input) else {
                    continue;
                };
                let readable = state
                    .read()
                    .map(|state| state.reads_container(detail.group, account))
                    .unwrap_or(false);
                if !readable {
                    if let Some(object) = card
                        .input
                        .as_mut()
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        object.remove("completed");
                        object.remove("next_steps");
                        object.remove("failure");
                    }
                    message.task_status = Some(TaskStatusHydration {
                        items: Vec::new(),
                        hidden: true,
                    });
                    continue;
                }
                let Some(entry) = hydrated
                    .get(&TaskStatusTargetKey::Task(detail.task))
                    .cloned()
                else {
                    message.task_status = None;
                    continue;
                };
                message.task_status = Some(TaskStatusHydration {
                    items: vec![entry],
                    hidden: false,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Answers the read-only `task_status_refresh` command for the caller.
pub(crate) async fn refresh(
    core: &Core<'_>,
    account: &Account,
    tasks: Option<Vec<Id>>,
    threads: Option<Vec<TaskStatusThreadTarget>>,
) -> Result<Outcome, ApiError> {
    let tasks = tasks.unwrap_or_default();
    let threads = threads.unwrap_or_default();
    if tasks.len() > MAX_TASK_STATUS_REFRESH_TARGETS
        || threads.len() > MAX_TASK_STATUS_REFRESH_TARGETS
    {
        return Err(ApiError::invalid_argument(format!(
            "task_status_refresh accepts at most {MAX_TASK_STATUS_REFRESH_TARGETS} tasks and {MAX_TASK_STATUS_REFRESH_TARGETS} threads"
        )));
    }
    let mut target_tasks: Vec<Id> = Vec::new();
    for task in tasks {
        if !target_tasks.contains(&task) {
            target_tasks.push(task);
        }
    }
    let mut target_threads: Vec<(Id, Id)> = Vec::new();
    for target in threads {
        let pair = (target.group, target.thread);
        if !target_threads.contains(&pair) {
            target_threads.push(pair);
        }
    }
    let targets = TaskStatusTargets {
        tasks: target_tasks.clone(),
        threads: target_threads.clone(),
    };
    let hydrated =
        hydrate_task_status_targets(core.store, core.state, account.id, &targets).await?;
    let mut items = Vec::new();
    for task in &target_tasks {
        if let Some(entry) = hydrated.get(&TaskStatusTargetKey::Task(*task)) {
            items.push(entry.clone());
        }
    }
    for (group, thread) in &target_threads {
        if let Some(entry) = hydrated.get(&TaskStatusTargetKey::Thread {
            group: *group,
            thread: *thread,
        }) {
            items.push(entry.clone());
        }
    }
    Outcome::read(TaskStatusRefreshResult { items })
}
