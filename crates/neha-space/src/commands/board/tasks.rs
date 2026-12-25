//! The Task commands a User writes: create, promote, update, read, cancel,
//! and reopen, with the assignee rule every Task write shares.

use super::*;

/// Who is writing a Task's assignee, which decides whether an unassigned Task
/// on a Board without claimants is allowed and whether refusals list the
/// container's assignable Bots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TaskWriter {
    User,
    Bot,
}

fn check_group_assignee(
    state: &neha_record::state::State,
    group: Id,
    account: Id,
    assignee: Id,
) -> Result<(), &'static str> {
    if !state
        .bot_container_role(group, assignee)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    {
        return Err("the assignee cannot post in the Group");
    }
    if state.can_use_bot(assignee, account).is_none() {
        return Err("the User cannot use the assignee");
    }
    Ok(())
}

/// Lists the Bots in `container` that `account` may assign to a Task, sorted
/// deterministically by name then id so Bot refusals stay stable and actionable.
fn assignable_bots(state: &State, container: Id, account: Id) -> Vec<(Id, &str)> {
    let mut bots: Vec<(Id, &str)> = state
        .bots
        .values()
        .filter(|bot| {
            state
                .bot_container_role(container, bot.id)
                .is_some_and(|role| role.includes(GroupRole::Post))
                && state.can_use_bot(bot.id, account).is_some()
        })
        .map(|bot| (bot.id, bot.name.as_str()))
        .collect();
    bots.sort_by(|left, right| left.1.cmp(right.1).then_with(|| left.0.cmp(&right.0)));
    bots
}

fn assignable_bots_suffix(state: &State, container: Id, account: Id) -> String {
    let bots = assignable_bots(state, container, account);
    if bots.is_empty() {
        "; no Bot in this Group or Board can be assigned".to_owned()
    } else {
        let listed = bots
            .into_iter()
            .map(|(id, name)| format!("{name} ({id})"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("; assignable Bots here: {listed}")
    }
}

/// The single authoritative check for who can work a Task in `container`.
///
/// - A plain Group (not a Board, and not attached to a legacy Board) has no
///   claimants, so every Task written or updated there must name an assignable
///   Bot on both User and Bot paths.
/// - A standalone Board allows Users to leave a Task unassigned (claimants may
///   be added later), while a Bot may leave a Task unassigned only when the
///   Board already has a live claimant that can post there.
/// - Legacy attached Boards keep their historical behavior.
pub(super) fn validate_task_assignee_reason(
    state: &State,
    container: Id,
    account: Id,
    assignee: Option<Id>,
    writer: TaskWriter,
) -> Result<(), String> {
    let bot_suffix = || match writer {
        TaskWriter::User => String::new(),
        TaskWriter::Bot => assignable_bots_suffix(state, container, account),
    };
    if let Some(assignee) = assignee {
        return check_group_assignee(state, container, account, assignee)
            .map_err(|reason| format!("{reason}{}", bot_suffix()));
    }
    match state.container_kind(container) {
        Some(neha_record::state::ContainerKind::Group) => {
            if state
                .groups
                .get(&container)
                .is_some_and(|group| group.board_id.is_none())
            {
                return Err(format!(
                    "a Task in a Group requires an assignee{}",
                    bot_suffix()
                ));
            }
            Ok(())
        }
        Some(neha_record::state::ContainerKind::Board) => {
            if writer == TaskWriter::Bot {
                let has_claimant = state.boards.get(&container).is_some_and(|board| {
                    board.claimants.iter().any(|bot| {
                        state.bots.contains_key(bot)
                            && state
                                .bot_container_role(container, *bot)
                                .is_some_and(|role| role.includes(GroupRole::Post))
                    })
                });
                if !has_claimant {
                    return Err(format!(
                        "a Board without claimants requires an assignee{}",
                        bot_suffix()
                    ));
                }
            }
            Ok(())
        }
        Some(neha_record::state::ContainerKind::Chat) | None => {
            Err("a Task belongs to a Group or Board".to_owned())
        }
    }
}

fn validate_task_assignee(
    state: &State,
    container: Id,
    account: Id,
    assignee: Option<Id>,
    writer: TaskWriter,
) -> Result<(), ApiError> {
    validate_task_assignee_reason(state, container, account, assignee, writer)
        .map_err(ApiError::invalid_argument)
}

pub(super) async fn load_task(
    store: &neha_record_sql::store::ProjectedStore,
    task: Id,
) -> Result<neha_record::state::TaskView, ApiError> {
    store
        .reader()
        .task_by_id(task)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Task"))
}

fn can_manage(
    state: &neha_record::state::State,
    task: &neha_record::state::TaskView,
    account: Id,
) -> bool {
    task.owner == account
        || state
            .container_role(task.group, account)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
}

/// Reads one Task from SQL and checks the Account may change it.
///
/// The lookup runs first so a missing Task reads as "no such Task" even for an
/// Account that could not manage it.
async fn load_managed_task(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    task_id: Id,
    account: &Account,
) -> Result<TaskView, ApiError> {
    let view = load_task(store, task_id).await?;
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    if state.boards.contains_key(&view.group) || !state.groups.contains_key(&view.group) {
        group_post(&state, view.group, account.id)?;
    } else if state.container_archived(view.group) {
        if !state.reads_container(view.group, account.id) {
            return Err(ApiError::not_found("no such Group or Board"));
        }
        return Err(ApiError::conflict("the Group is archived"));
    }
    if !can_manage(&state, &view, account.id) {
        return Err(ApiError::forbidden(
            "only the Task owner or a Group manager changes it",
        ));
    }
    Ok(view)
}

fn task_result(task: &neha_record::state::TaskView) -> serde_json::Value {
    json!(task)
}

/// Optional schema-73 parameters for creating a Task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TaskCreateOptions {
    /// Optional concise readable title (1..=120 chars, no bare `@mention`).
    pub(crate) title: Option<String>,
    /// Optional explicit initial state (`draft` or `ready`).
    pub(crate) state: Option<TaskState>,
    /// When `state == Some(TaskState::Draft)`, queue an immediate alignment Run
    /// on the new Thread without claiming the Task.
    pub(crate) start_run: bool,
}

/// Refuses schema-73 writes (`TaskState::Draft`, `Task.title`, `GroupArchived`)
/// while a PostgreSQL rolling upgrade still has N-1 Pods (`min_reader_version < 73`).
pub(crate) async fn require_unified_group_task_writable(
    store: &neha_record_sql::store::ProjectedStore,
) -> Result<(), ApiError> {
    if !store
        .unified_group_task_writable()
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::unavailable(
            "this Space is mid-upgrade; finish migrate-schema --contract before using Draft Tasks, Task titles, or Group archive",
        ));
    }
    Ok(())
}

pub(super) fn normalize_optional_title(title: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(raw) = title else {
        return Ok(None);
    };
    let trimmed = raw.trim().to_owned();
    neha::record::validate_task_title(Some(&trimmed), false)
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    Ok(Some(trimmed))
}

pub(super) fn check_backlog_state(state: Option<TaskState>) -> Result<Option<TaskState>, ApiError> {
    match state {
        None | Some(TaskState::Draft | TaskState::Ready) => Ok(state),
        Some(_) => Err(ApiError::invalid_argument(
            "Task state must be \"draft\" or \"ready\"",
        )),
    }
}

pub(super) fn task_created_event_draft(
    author: Author,
    acting: Option<Id>,
    data: TaskCreated,
) -> Result<EventDraft, ApiError> {
    let version = if data.state == TaskState::Draft || data.title.is_some() {
        2
    } else {
        1
    };
    let draft = EventDraft::new(
        EventKind::TaskCreated,
        author,
        serde_json::to_value(data).map_err(json_error)?,
    )
    .at_version(version);
    Ok(match acting {
        Some(acting) => draft.acting(acting),
        None => draft,
    })
}

pub(super) fn task_updated_event_draft(
    author: Author,
    acting: Option<Id>,
    data: TaskUpdated,
) -> Result<EventDraft, ApiError> {
    let version = if data.title.is_some() || data.clear_title.is_some() {
        2
    } else {
        1
    };
    let draft = EventDraft::new(
        EventKind::TaskUpdated,
        author,
        serde_json::to_value(data).map_err(json_error)?,
    )
    .at_version(version);
    Ok(match acting {
        Some(acting) => draft.acting(acting),
        None => draft,
    })
}

pub(super) fn task_state_changed_event_draft(
    author: Author,
    acting: Option<Id>,
    data: TaskStateChanged,
) -> Result<EventDraft, ApiError> {
    let version = if data.state == TaskState::Draft { 2 } else { 1 };
    let draft = EventDraft::new(
        EventKind::TaskStateChanged,
        author,
        serde_json::to_value(data).map_err(json_error)?,
    )
    .at_version(version);
    Ok(match acting {
        Some(acting) => draft.acting(acting),
        None => draft,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn task_create(
    command: CommandEnvelope<'_>,
    group: Id,
    text: String,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
    options: TaskCreateOptions,
) -> Result<Outcome, ApiError> {
    create_task(
        command,
        CreateTaskInput {
            group,
            title: options.title,
            text,
            initial_state: options.state,
            start_run: options.start_run,
            assignee,
            tags,
            needs,
            source: None,
            bot_origin: None,
        },
    )
    .await
}

/// Creates a Task from a Bot Run, recording the Bot as its author and carrying
/// the Run's external taint and verified source Message.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn task_create_from_bot(
    command: CommandEnvelope<'_>,
    group: Id,
    text: String,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
    options: TaskCreateOptions,
    origin: BotTaskOrigin,
) -> Result<Outcome, ApiError> {
    create_task(
        command,
        CreateTaskInput {
            group,
            title: options.title,
            text,
            initial_state: options.state,
            start_run: options.start_run,
            assignee,
            tags,
            needs,
            source: None,
            bot_origin: Some(origin),
        },
    )
    .await
}

/// What one Task creation names, beyond the command it answers.
struct CreateTaskInput {
    /// The Group or Board the Task belongs to.
    group: Id,
    /// Optional concise readable title.
    title: Option<String>,
    /// The Task's text, or the Message a promotion takes it from.
    text: String,
    /// Optional explicit initial state (`draft` or `ready`).
    initial_state: Option<TaskState>,
    /// When `initial_state == Some(Draft)`, start an immediate alignment Run.
    start_run: bool,
    /// The Bot the Task is assigned to, when one is named.
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
    /// The Group and Message a promotion names, when one does.
    source: Option<(Id, Id)>,
    /// The Bot Run creating the Task, when a tool does.
    bot_origin: Option<BotTaskOrigin>,
}

async fn create_task(
    command: CommandEnvelope<'_>,
    input: CreateTaskInput,
) -> Result<Outcome, ApiError> {
    let CreateTaskInput {
        group,
        title,
        text,
        initial_state,
        start_run,
        assignee,
        tags,
        needs,
        source,
        bot_origin,
    } = input;
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    let title = normalize_optional_title(title)?;
    let initial_state = check_backlog_state(initial_state)?;
    if start_run && initial_state != Some(TaskState::Draft) {
        return Err(ApiError::invalid_argument(
            "start_run is only valid when state is \"draft\"",
        ));
    }
    if title.is_some() || initial_state == Some(TaskState::Draft) {
        require_unified_group_task_writable(context.store).await?;
    }
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let mut containers = vec![group];
    if let Some((source, _)) = source {
        containers.push(source);
    }
    let _group_lock = context.locks.groups().lock_many(&containers).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let need_views = context
        .store
        .reader()
        .tasks_by_ids(&needs)
        .await
        .map_err(store_error)?;
    let (message, task, state) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some((source, _)) = source {
            state
                .reads_group(source, account.id)
                .ok_or_else(|| ApiError::not_found("no such source Group"))?;
            state
                .reads_board(group, account.id)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
        }
        group_post(&state, group, account.id)?;
        // `create_task` serves direct User writes and `space_create_board` /
        // `space_route_to_board` (which set up a User's standalone Board before
        // claimants are added). Plain Groups still require an assignee here.
        validate_task_assignee(&state, group, account.id, assignee, TaskWriter::User)?;
        for need in &needs {
            let need = need_views
                .get(need)
                .filter(|task| task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            if need.state == TaskState::Canceled {
                return Err(ApiError::invalid_argument(
                    "a canceled Task cannot be a need",
                ));
            }
        }
        let task = Id::new();
        let message = Id::new();
        let state = if initial_state == Some(TaskState::Draft) {
            TaskState::Draft
        } else if needs.iter().all(|need| {
            need_views
                .get(need)
                .is_some_and(|task| task.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        (message, task, state)
    };
    let result = json!({"task": task, "message": message, "state": state, "user": account.id});
    let mut seed = json!({
        "message": message, "chat": group, "text": text, "mentions": [], "all_bots": false,
    });
    if let Some((source_group, source_message)) = source {
        seed["card"] = json!({"kind": "promotion", "input": {"group": source_group, "message": source_message}});
    }
    // Only a Message authored by the acting User is a trusted origin. A
    // Bot-written Thread root or Task text is never trusted as one. A direct
    // User creation's root Message is authored by that User by construction.
    let origin_message = if let Some(origin) = bot_origin {
        match origin.origin_message {
            Some(id) => {
                let message = context
                    .store
                    .reader()
                    .message_by_id(id)
                    .await
                    .map_err(store_error)?;
                message
                    .filter(|message| message.author == Author::User(account.id))
                    .map(|_| id)
            }
            None => None,
        }
    } else if let Some((source_group, source_message)) = source {
        let message = context
            .store
            .reader()
            .message_by_id(source_message)
            .await
            .map_err(store_error)?;
        message
            .filter(|message| {
                message.chat == source_group && message.author == Author::User(account.id)
            })
            .map(|_| source_message)
    } else {
        Some(message)
    };
    let external_taint = bot_origin
        .is_some_and(|origin| origin.external_taint)
        .then_some(true);
    let author = bot_origin
        .map(|origin| Author::Bot(origin.bot))
        .unwrap_or(Author::User(account.id));
    let acting = bot_origin.map(|_| account.id);
    let draft = |kind: EventKind, data: Value| {
        let draft = EventDraft::new(kind, author, data);
        if let Some(acting) = acting {
            draft.acting(acting)
        } else {
            draft
        }
    };
    let mut drafts = vec![
        draft(EventKind::MessageAdded, seed),
        task_created_event_draft(
            author,
            acting,
            TaskCreated {
                task,
                group,
                root_message: message,
                title,
                owner: account.id,
                assignee,
                tags,
                needs,
                state,
                source_group: source.map(|(group, _)| group),
                source_message: source.map(|(_, message)| message),
                origin_message,
                external_taint,
            },
        )?,
    ];
    if let Some(assignee) = assignee {
        drafts.push(draft(
            EventKind::MessageAdded,
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Assigned to the Bot.",
                "mentions": [assignee],
                "all_bots": false,
                "reply_to": message,
            }),
        ));
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    drop(_group_lock);
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    if state == TaskState::Draft {
        if start_run
            && let Some(bot) = assignee
            && let Some(queued_bot) = queue_draft_alignment_run(
                context.store,
                context.state,
                context.runs,
                group,
                message,
                bot,
                account.id,
                external_taint.unwrap_or(false),
            )
            .await?
        {
            outcome.queued.push(queued_bot);
        }
    } else {
        outcome.queued = schedule_ready(context, group).await?;
    }
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) async fn task_promote(
    command: CommandEnvelope<'_>,
    message: Id,
    board: Option<Id>,
    title: Option<String>,
    initial_state: Option<TaskState>,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    let title = normalize_optional_title(title)?;
    let initial_state = check_backlog_state(initial_state)?;
    if title.is_some() || initial_state == Some(TaskState::Draft) {
        require_unified_group_task_writable(context.store).await?;
    }
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let projected_message = context
        .store
        .reader()
        .message_by_id(message)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Message"))?;
    let group = projected_message.chat;
    // Check read authority before disclosing whether the Message exists as a
    // Thread root or reply.
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.reads_group(group, account.id).is_none() {
            return Err(ApiError::not_found("no such Message"));
        }
    }
    if projected_message.reply_to.is_some() {
        return Err(ApiError::invalid_argument(
            "only a root Message becomes a Task",
        ));
    }
    // A Message that a Run recorded inside a Thread inherits the Thread without
    // naming a reply, so the reply check alone would promote a Bot's follow-up.
    if projected_message.thread_id != Some(message) {
        return Err(ApiError::invalid_argument(
            "only a root Message becomes a Task",
        ));
    }
    if let Some(board) = board {
        return create_task(
            CommandEnvelope {
                context,
                account,
                command_id,
                fingerprint,
            },
            CreateTaskInput {
                group: board,
                title,
                text: projected_message.text,
                initial_state,
                start_run: false,
                assignee,
                tags,
                needs,
                source: Some((group, message)),
                bot_origin: None,
            },
        )
        .await;
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.groups.contains_key(&group) {
            return Err(ApiError::invalid_argument("a Task belongs to a Group"));
        }
    }
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let projected_tasks = context
        .store
        .reader()
        .tasks_for_groups(&[group], false)
        .await
        .map_err(store_error)?;
    let thread_exists = context
        .store
        .reader()
        .thread(Some(group), message)
        .await
        .map_err(store_error)?
        .is_some();
    let (task_id, state, data) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        group_post(&state, group, account.id)?;
        if !thread_exists {
            return Err(ApiError::not_found("no such Message"));
        }
        validate_task_assignee(&state, group, account.id, assignee, TaskWriter::User)?;
        for need in &needs {
            let need = projected_tasks
                .iter()
                .find(|task| task.task == *need)
                .filter(|task| task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            if need.state == TaskState::Canceled {
                return Err(ApiError::invalid_argument(
                    "a canceled Task cannot be a need",
                ));
            }
        }
        if let Some(existing) = projected_tasks
            .iter()
            .find(|task| task.root_message == message)
        {
            return Ok(Outcome {
                committed: None,
                result: task_result(existing),
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        let task_id = Id::new();
        let state = if initial_state == Some(TaskState::Draft) {
            TaskState::Draft
        } else if needs.iter().all(|need| {
            projected_tasks
                .iter()
                .find(|task| task.task == *need)
                .is_some_and(|task| task.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        let data = TaskCreated {
            task: task_id,
            group,
            root_message: message,
            title,
            owner: account.id,
            assignee,
            tags,
            needs,
            state,
            source_group: None,
            source_message: None,
            origin_message: (projected_message.author == Author::User(account.id))
                .then_some(message),
            external_taint: None,
        };
        (task_id, state, data)
    };
    let result = json!({"task": task_id, "message": message, "state": state});
    let mut drafts = vec![task_created_event_draft(
        Author::User(account.id),
        None,
        data,
    )?];
    if let Some(assignee) = assignee {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Assigned to the Bot.",
                "mentions": [assignee],
                "all_bots": false,
                "reply_to": message,
            }),
        ));
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    if state != TaskState::Draft {
        outcome.queued = schedule_container_locked(
            context.store,
            context.state,
            context.runs,
            group,
            context.config.limits.max_concurrent_runs_per_bot,
        )
        .await?;
    }
    drop(_group_lock);
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) async fn task_update(
    command: CommandEnvelope<'_>,
    task_id: Id,
    title: Option<String>,
    clear_title: bool,
    clear_assignee: bool,
    assignee: Option<Id>,
    tags: Option<Vec<String>>,
    needs: Option<Vec<Id>>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    if clear_title && title.is_some() {
        return Err(ApiError::invalid_argument(
            "a Task can name or clear its title, not both",
        ));
    }
    let title = normalize_optional_title(title)?;
    if title.is_some() || clear_title {
        require_unified_group_task_writable(context.store).await?;
    }
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if clear_assignee && assignee.is_some() {
        return Err(ApiError::invalid_argument(
            "a Task can name or clear its assignee, not both",
        ));
    }
    let initial_view = load_managed_task(context.store, context.state, task_id, account).await?;
    let (group, root_message) = (initial_view.group, initial_view.root_message);
    if clear_assignee || assignee.is_some() {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_task_assignee(
            &state,
            group,
            account.id,
            if clear_assignee { None } else { assignee },
            TaskWriter::User,
        )?;
    }
    if let Some(needs) = &needs {
        for need in needs {
            if *need == task_id {
                return Err(ApiError::invalid_argument("a Task cannot need itself"));
            }
        }
        let group_tasks: std::collections::HashMap<Id, TaskView> = context
            .store
            .reader()
            .tasks_for_groups(&[group], false)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|task| (task.task, task))
            .collect();
        for need in needs {
            group_tasks
                .get(need)
                .filter(|task| task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
        }
        if neha_record::state::board::forms_cycle_in_map(&group_tasks, task_id, needs) {
            return Err(ApiError::invalid_argument(
                "a Task's dependencies cannot form a cycle",
            ));
        }
    }
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = load_managed_task(context.store, context.state, task_id, account).await?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.is_threaded_container(view.group) {
            return Err(ApiError::not_found("no such Group"));
        }
        if clear_assignee || assignee.is_some() {
            validate_task_assignee(
                &state,
                view.group,
                account.id,
                if clear_assignee { None } else { assignee },
                TaskWriter::User,
            )?;
        }
    }
    let group_tasks: Option<std::collections::HashMap<Id, TaskView>> = if let Some(needs) = &needs {
        let tasks: std::collections::HashMap<Id, TaskView> = context
            .store
            .reader()
            .tasks_for_groups(&[view.group], false)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|task| (task.task, task))
            .collect();
        for need in needs {
            tasks
                .get(need)
                .filter(|task| task.group == view.group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
        }
        if neha_record::state::board::forms_cycle_in_map(&tasks, task_id, needs) {
            return Err(ApiError::invalid_argument(
                "a Task's dependencies cannot form a cycle",
            ));
        }
        Some(tasks)
    } else {
        None
    };
    let transition = if !matches!(view.state, TaskState::Waiting | TaskState::Ready) {
        None
    } else {
        let effective_needs = needs.as_ref().unwrap_or(&view.needs);
        let need_views = match group_tasks {
            Some(tasks) => tasks,
            None => context
                .store
                .reader()
                .tasks_by_ids(effective_needs)
                .await
                .map_err(store_error)?,
        };
        let complete = effective_needs.iter().all(|need| {
            need_views
                .get(need)
                .is_some_and(|need| need.state == TaskState::Completed)
        });
        let target = if complete {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        (target != view.state).then_some((view.owner, target))
    };
    let data = TaskUpdated {
        task: task_id,
        title,
        clear_title: clear_title.then_some(true),
        clear_assignee: clear_assignee.then_some(true),
        assignee,
        tags,
        needs,
    };
    let result = json!({"task": task_id});
    let mut drafts = vec![task_updated_event_draft(
        Author::User(account.id),
        None,
        data,
    )?];
    if let Some((owner, state)) = transition {
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account.id),
            serde_json::to_value(TaskStateChanged {
                task: task_id,
                state,
                run: None,
                bot: None,
                by: owner,
                reason: None,
            })
            .map_err(json_error)?,
        ));
    }
    if let Some(assignee) = assignee {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Assigned to the Bot.",
                "mentions": [assignee],
                "all_bots": false,
                "reply_to": root_message,
            }),
        ));
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    drop(_group_lock);
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    outcome.queued = schedule_ready(context, group).await?;
    Ok(outcome)
}

pub(in crate::commands) async fn task_list(
    context: &CommandContext<'_>,
    account: &Account,
    group: Option<Id>,
    board: Option<Id>,
    after_task: Option<Id>,
    limit: Option<usize>,
) -> Result<Outcome, ApiError> {
    if limit == Some(0) {
        return Err(ApiError::invalid_argument("limit must be at least 1"));
    }
    let effective_limit = limit
        .unwrap_or(neha::surface::DEFAULT_TASK_LIST_LIMIT)
        .min(neha::surface::MAX_TASK_LIST_LIMIT);
    let scoped: Result<(Vec<Id>, Option<neha_record::state::BoardView>), ApiError> = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(group) = group {
            group_read(&state, group, account.id)?;
            Ok((vec![group], None))
        } else if let Some(board) = board {
            let view = state
                .boards
                .get(&board)
                .filter(|view| state.board_readable(view, account.id, account.administers()))
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            let groups = state
                .groups
                .values()
                .filter(|group| group.board_id == Some(board))
                .map(|group| group.id)
                .chain(view.standalone.then_some(board))
                .collect();
            Ok((groups, Some(view.clone())))
        } else {
            let groups = state
                .groups
                .values()
                .filter(|group| state.reads_group(group.id, account.id).is_some())
                .map(|group| group.id)
                .chain(
                    state
                        .boards
                        .values()
                        .filter(|board| board.standalone && board.grants().can_read(account.id))
                        .map(|board| board.board),
                )
                .collect();
            Ok((groups, None))
        }
    };
    let (groups, board) = scoped?;
    // Tag-filtered legacy Boards need filtering before truncating to `effective_limit`;
    // standalone/unfiltered lists push `LIMIT` straight to SQL.
    let sql_limit = match &board {
        Some(view) if !view.tags.is_empty() => None,
        _ => Some(effective_limit),
    };
    let mut tasks = tasks_for_groups_page(
        context.store,
        context.state,
        groups,
        account.id,
        after_task,
        sql_limit,
    )
    .await?;
    if let Some(board) = board {
        read(context.state, |state| {
            let board = state
                .boards
                .get(&board.board)
                .filter(|view| state.board_readable(view, account.id, account.administers()))
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            tasks.retain(|task| {
                (board.standalone && task.group == board.board)
                    || state
                        .groups
                        .get(&task.group)
                        .is_some_and(|group| group.board_id == Some(board.board))
                        && (board.tags.is_empty()
                            || task.tags.iter().any(|tag| board.tags.contains(tag)))
            });
            tasks.truncate(effective_limit);
            Ok(json!(tasks))
        })
    } else {
        read(context.state, |_| Ok(json!(tasks)))
    }
}

pub(in crate::commands) async fn task_show(
    context: &CommandContext<'_>,
    account: &Account,
    task_id: Id,
) -> Result<Outcome, ApiError> {
    let view = context
        .store
        .reader()
        .task_by_id(task_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Task"))?;
    read(context.state, |state| {
        group_read(state, view.group, account.id)?;
        Ok(task_result(&view))
    })
}

async fn task_state(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task_id: Id,
    state: TaskState,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (group, thread) = {
        let view = load_managed_task(context.store, context.state, task_id, account).await?;
        if state == TaskState::Canceled
            && matches!(view.state, TaskState::Completed | TaskState::Canceled)
        {
            return Err(ApiError::invalid_argument(
                "a finished or canceled Task cannot be canceled again",
            ));
        }
        if state == TaskState::Ready
            && !matches!(view.state, TaskState::Completed | TaskState::Failed)
        {
            return Err(ApiError::invalid_argument(
                "only a completed or failed Task can be reopened",
            ));
        }
        (view.group, view.thread)
    };
    let result = json!({"task": task_id, "state": state});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account.id),
            serde_json::to_value(TaskStateChanged {
                task: task_id,
                state,
                run: None,
                bot: None,
                by: account.id,
                reason: None,
            })
            .map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    if matches!(state, TaskState::Canceled | TaskState::Completed)
        && let Some(worker) = context.worker
    {
        worker.clear_deferred_wakes_for_thread(group, thread);
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(in crate::commands) async fn task_cancel(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task_id: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let group = load_managed_task(context.store, context.state, task_id, account)
        .await?
        .group;
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    loop {
        let view = load_managed_task(context.store, context.state, task_id, account).await?;
        let (run_id, bot) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            // The Bot comes from the Task's own claim: the bound Run may have
            // ended and left Hot while its Subagents still work, and canceling
            // the Task must still reach them.
            let bot = view.claimed_by.or_else(|| {
                view.active_run
                    .and_then(|run| state.runs.get(&run).map(|run| run.bot))
            });
            (view.active_run, bot)
        };
        let (Some(run_id), Some(bot)) = (run_id, bot) else {
            return task_state(
                context,
                account,
                command_id,
                fingerprint,
                task_id,
                TaskState::Canceled,
            )
            .await;
        };
        let _gate = context.runs.gate(bot).await;
        // The Run writer holds the same gate, so this second read is the one
        // the append settles. A completion that won the race leaves nothing
        // to cancel and must not leave a canceled Task with a live Run.
        let binding_task =
            load_managed_task(context.store, context.state, task_id, account).await?;
        let (owner, still_bound, active) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            // A bound Run that already ended writes nothing more; its Task is
            // canceled all the same, and the Subagents it spawned still stop.
            let active = state
                .runs
                .get(&run_id)
                .filter(|run| run.status.is_active())
                .cloned();
            (
                binding_task.owner,
                binding_task.active_run == Some(run_id),
                active,
            )
        };
        if !still_bound {
            continue;
        }
        // Cancel ends the whole claim, so it needs the whole claim: the
        // record must name every participant and the Run that opened it
        // before anything is written.
        let chain = resolve_claim(context.store, context.state, &binding_task).await?;
        let result = json!({"task": task_id, "state": TaskState::Canceled});
        let mut drafts = if let Some(run) = &active {
            crate::commands::runs::stop_end_events(context, run).await?
        } else {
            Vec::new()
        };
        // Cancel always ends the Task's claim, even when the bound Run already
        // ended and has no end left to write: its live children and the delivery
        // Runs that continue it stop in this transaction. A binding that was
        // still active was ended above, with the Actions it left unfinished,
        // so the cascade leaves it to that one end.
        let ended = active
            .iter()
            .map(|run| run.id)
            .collect::<std::collections::HashSet<_>>();
        let cascade_ids: Vec<Id> = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            chain
                .ending_runs(&state)
                .into_iter()
                .filter(|id| !ended.contains(id))
                .collect()
        };
        let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
            &context.store.reader(),
            context.state,
            &cascade_ids,
        )
        .await
        .map_err(store_error)?;
        {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            drafts.extend(claim_cascade_drafts_except(
                &state,
                &chain,
                &ended,
                &pending_approvals,
            ));
        };
        drafts.insert(
            0,
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::User(account.id),
                serde_json::to_value(TaskStateChanged {
                    task: task_id,
                    state: TaskState::Canceled,
                    run: None,
                    bot: None,
                    by: owner,
                    reason: None,
                })
                .map_err(json_error)?,
            ),
        );
        let appended = append(
            context.store,
            command_id,
            fingerprint,
            drafts,
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        crate::commands::runs::release_ended_executions(context, &appended.events);
        if let Some(worker) = context.worker {
            worker.clear_deferred_wakes_for_thread(binding_task.group, binding_task.thread);
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![bot],
            events: appended.events,
        });
    }
}

pub(in crate::commands) async fn task_reopen(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task_id: Id,
) -> Result<Outcome, ApiError> {
    let view = load_task(context.store, task_id).await?;
    if view.owner != account.id {
        return Err(ApiError::forbidden("only the Task owner reopens it"));
    }
    let group = view.group;
    let mut outcome = task_state(
        context,
        account,
        command_id,
        fingerprint,
        task_id,
        TaskState::Ready,
    )
    .await?;
    outcome.queued = schedule_ready(context, group).await?;
    Ok(outcome)
}

/// Moves a Task between `draft` (Backlog shaping/alignment) and `ready`
/// (released for autonomous execution), optionally updating its readable title.
pub(in crate::commands) async fn task_set_state(
    command: CommandEnvelope<'_>,
    task_id: Id,
    target: TaskState,
    title: Option<String>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    check_backlog_state(Some(target))?;
    let title = normalize_optional_title(title)?;
    if target == TaskState::Draft || title.is_some() {
        require_unified_group_task_writable(context.store).await?;
    }
    if let Some(mut outcome) =
        replay_owned(context.store, command_id, &fingerprint, account).await?
    {
        if target == TaskState::Ready
            && let Ok(view) = load_task(context.store, task_id).await
        {
            outcome.queued = schedule_ready(context, view.group).await?;
        }
        return Ok(outcome);
    }
    let group = load_managed_task(context.store, context.state, task_id, account)
        .await?
        .group;
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(mut outcome) =
        replay_owned(context.store, command_id, &fingerprint, account).await?
    {
        drop(_group_lock);
        if target == TaskState::Ready {
            outcome.queued = schedule_ready(context, group).await?;
        }
        return Ok(outcome);
    }
    loop {
        let view = load_managed_task(context.store, context.state, task_id, account).await?;
        if target == TaskState::Ready {
            if matches!(
                view.state,
                TaskState::Claimed | TaskState::Blocked | TaskState::Canceled
            ) {
                return Err(ApiError::invalid_argument(
                    "only a draft, waiting, ready, completed, or failed Task can be set to ready",
                ));
            }
            let need_views = context
                .store
                .reader()
                .tasks_by_ids(&view.needs)
                .await
                .map_err(store_error)?;
            let effective = if view.needs.iter().all(|need| {
                need_views
                    .get(need)
                    .is_some_and(|need| need.state == TaskState::Completed)
            }) {
                TaskState::Ready
            } else {
                TaskState::Waiting
            };
            let result = json!({"task": task_id, "state": effective});
            let mut drafts = Vec::new();
            if let Some(title) = title.clone() {
                drafts.push(task_updated_event_draft(
                    Author::User(account.id),
                    None,
                    TaskUpdated {
                        task: task_id,
                        title: Some(title),
                        clear_title: None,
                        clear_assignee: None,
                        assignee: None,
                        tags: None,
                        needs: None,
                    },
                )?);
            }
            drafts.push(task_state_changed_event_draft(
                Author::User(account.id),
                None,
                TaskStateChanged {
                    task: task_id,
                    state: effective,
                    run: None,
                    bot: None,
                    by: account.id,
                    reason: None,
                },
            )?);
            let appended = append(
                context.store,
                command_id,
                fingerprint,
                drafts,
                Some(result.clone()),
                None,
            )
            .await?;
            if appended.existing {
                drop(_group_lock);
                let mut outcome = recorded_outcome(context.store, command_id).await?;
                outcome.queued = schedule_ready(context, group).await?;
                return Ok(outcome);
            }
            drop(_group_lock);
            let queued = schedule_ready(context, group).await?;
            return Ok(Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result,
                queued,
                events: appended.events,
            });
        }

        // target == TaskState::Draft
        if view.state == TaskState::Canceled {
            return Err(ApiError::invalid_argument(
                "a canceled Task cannot move back to draft",
            ));
        }
        let (run_id, bot) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let bot = view.claimed_by.or_else(|| {
                view.active_run
                    .and_then(|run| state.runs.get(&run).map(|run| run.bot))
            });
            (view.active_run, bot)
        };
        let (Some(run_id), Some(bot)) = (run_id, bot) else {
            let result = json!({"task": task_id, "state": TaskState::Draft});
            let mut drafts = Vec::new();
            if let Some(title) = title.clone() {
                drafts.push(task_updated_event_draft(
                    Author::User(account.id),
                    None,
                    TaskUpdated {
                        task: task_id,
                        title: Some(title),
                        clear_title: None,
                        clear_assignee: None,
                        assignee: None,
                        tags: None,
                        needs: None,
                    },
                )?);
            }
            drafts.push(task_state_changed_event_draft(
                Author::User(account.id),
                None,
                TaskStateChanged {
                    task: task_id,
                    state: TaskState::Draft,
                    run: None,
                    bot: None,
                    by: account.id,
                    reason: None,
                },
            )?);
            let appended = append(
                context.store,
                command_id,
                fingerprint,
                drafts,
                Some(result.clone()),
                None,
            )
            .await?;
            if appended.existing {
                return recorded_outcome(context.store, command_id).await;
            }
            return Ok(Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result,
                queued: Vec::new(),
                events: appended.events,
            });
        };

        let _gate = context.runs.gate(bot).await;
        let binding_task =
            load_managed_task(context.store, context.state, task_id, account).await?;
        let (still_bound, active) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let active = state
                .runs
                .get(&run_id)
                .filter(|run| run.status.is_active())
                .cloned();
            (binding_task.active_run == Some(run_id), active)
        };
        if !still_bound {
            continue;
        }
        let chain = resolve_claim(context.store, context.state, &binding_task).await?;
        let result = json!({"task": task_id, "state": TaskState::Draft});
        let mut drafts = if let Some(run) = &active {
            crate::commands::runs::stop_end_events(context, run).await?
        } else {
            Vec::new()
        };
        let ended = active
            .iter()
            .map(|run| run.id)
            .collect::<std::collections::HashSet<_>>();
        let cascade_ids: Vec<Id> = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            chain
                .ending_runs(&state)
                .into_iter()
                .filter(|id| !ended.contains(id))
                .collect()
        };
        let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
            &context.store.reader(),
            context.state,
            &cascade_ids,
        )
        .await
        .map_err(store_error)?;
        {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            drafts.extend(claim_cascade_drafts_except(
                &state,
                &chain,
                &ended,
                &pending_approvals,
            ));
        }
        let mut prefix = Vec::new();
        if let Some(title) = title.clone() {
            prefix.push(task_updated_event_draft(
                Author::User(account.id),
                None,
                TaskUpdated {
                    task: task_id,
                    title: Some(title),
                    clear_title: None,
                    clear_assignee: None,
                    assignee: None,
                    tags: None,
                    needs: None,
                },
            )?);
        }
        prefix.push(task_state_changed_event_draft(
            Author::User(account.id),
            None,
            TaskStateChanged {
                task: task_id,
                state: TaskState::Draft,
                run: None,
                bot: None,
                by: account.id,
                reason: None,
            },
        )?);
        prefix.extend(drafts);
        let appended = append(
            context.store,
            command_id,
            fingerprint,
            prefix,
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        crate::commands::runs::release_ended_executions(context, &appended.events);
        if let Some(worker) = context.worker {
            worker.clear_deferred_wakes_for_thread(binding_task.group, binding_task.thread);
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![bot],
            events: appended.events,
        });
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, Event, EventKind, GroupMemberRef, GroupRole};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha_record::state::{BoardView, GroupMemberView, GroupView, State};
    use serde_json::json;

    use super::{TaskWriter, assignable_bots, validate_task_assignee_reason};

    fn apply(
        state: &mut State,
        seq: i64,
        kind: EventKind,
        author: Author,
        data: serde_json::Value,
    ) {
        state
            .apply(&Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author,
                acting: None,
                command: None,
                data,
            })
            .unwrap();
    }

    fn seed_bot(state: &mut State, seq: &mut i64, owner: Id, name: &str) -> (Id, Id) {
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        *seq += 1;
        apply(
            state,
            *seq,
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/ws",
                "sharing": "shared",
            }),
        );
        *seq += 1;
        apply(
            state,
            *seq,
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": name,
                "computer": computer,
                "chat": chat,
            }),
        );
        *seq += 1;
        apply(
            state,
            *seq,
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        );
        (bot, chat)
    }

    fn bot_grant(bot: Id, role: GroupRole) -> GroupMemberView {
        GroupMemberView {
            member: GroupMemberRef::Bot { id: bot },
            added_by: None,
            role,
            subscription: None,
        }
    }

    #[test]
    fn assignable_bots_filters_by_post_role_and_user_access_and_sorts_deterministically() {
        let mut state = State::default();
        let owner = Id::new();
        let other = Id::new();
        let mut seq = 0;

        let (bot_zeta, _) = seed_bot(&mut state, &mut seq, owner, "Zeta");
        let (bot_alpha_a, _) = seed_bot(&mut state, &mut seq, owner, "Alpha");
        let (bot_alpha_b, _) = seed_bot(&mut state, &mut seq, owner, "Alpha");
        let (bot_readonly, _) = seed_bot(&mut state, &mut seq, owner, "Reader");
        let (bot_other_private, _) = seed_bot(&mut state, &mut seq, other, "Secret");
        let (bot_outside, _) = seed_bot(&mut state, &mut seq, owner, "Outside");
        let _ = bot_outside;

        let board_id = Id::new();
        state.boards.insert(
            board_id,
            BoardView {
                board: board_id,
                owner,
                name: "Work".to_owned(),
                description: None,
                claimants: Vec::new(),
                tags: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                standalone: true,
                members: vec![
                    bot_grant(bot_zeta, GroupRole::Manage),
                    bot_grant(bot_alpha_b, GroupRole::Post),
                    bot_grant(bot_alpha_a, GroupRole::Post),
                    bot_grant(bot_readonly, GroupRole::Read),
                    bot_grant(bot_other_private, GroupRole::Post),
                ],
                everyone: None,
                archived: false,
                canvas: None,
                canvas_present: None,
                deleted_bots: Vec::new(),
            },
        );

        let listed = assignable_bots(&state, board_id, owner);
        let mut expected_alphas = [bot_alpha_a, bot_alpha_b];
        expected_alphas.sort();
        assert_eq!(
            listed,
            vec![
                (expected_alphas[0], "Alpha"),
                (expected_alphas[1], "Alpha"),
                (bot_zeta, "Zeta"),
            ]
        );
    }

    #[test]
    fn validate_task_assignee_reason_enforces_group_board_claimant_and_writer_rules() {
        let mut state = State::default();
        let owner = Id::new();
        let other = Id::new();
        let mut seq = 0;
        let (bot_post, chat_id) = seed_bot(&mut state, &mut seq, owner, "Worker");
        let (bot_read, _) = seed_bot(&mut state, &mut seq, owner, "Observer");
        let (bot_other, _) = seed_bot(&mut state, &mut seq, other, "PrivateOther");

        // 1. Plain Group (board_id = None): requires an assignable Bot on both User and Bot paths.
        let plain_group = Id::new();
        state.groups.insert(
            plain_group,
            GroupView {
                id: plain_group,
                owner,
                name: "Plain".to_owned(),
                description: None,
                created: Timestamp::UNIX_EPOCH,
                members: vec![
                    bot_grant(bot_post, GroupRole::Post),
                    bot_grant(bot_read, GroupRole::Read),
                    bot_grant(bot_other, GroupRole::Post),
                ],
                everyone: None,
                status: Default::default(),
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                canvas: None,
                canvas_present: None,
                background: None,
                last_message_preview: None,
            },
        );
        assert!(
            validate_task_assignee_reason(
                &state,
                plain_group,
                owner,
                Some(bot_post),
                TaskWriter::User
            )
            .is_ok()
        );
        let read_err_user = validate_task_assignee_reason(
            &state,
            plain_group,
            owner,
            Some(bot_read),
            TaskWriter::User,
        )
        .unwrap_err();
        assert!(!read_err_user.contains("assignable Bots here"));
        let read_err_bot = validate_task_assignee_reason(
            &state,
            plain_group,
            owner,
            Some(bot_read),
            TaskWriter::Bot,
        )
        .unwrap_err();
        assert!(read_err_bot.contains(&format!("Worker ({bot_post})")));
        assert!(
            validate_task_assignee_reason(
                &state,
                plain_group,
                owner,
                Some(bot_other),
                TaskWriter::User
            )
            .is_err()
        );
        assert!(
            validate_task_assignee_reason(&state, plain_group, owner, None, TaskWriter::User)
                .is_err()
        );
        assert!(
            validate_task_assignee_reason(&state, plain_group, owner, None, TaskWriter::Bot)
                .is_err()
        );

        // 2. Legacy Group attached to a Board (board_id = Some): allows unassigned Tasks.
        let legacy_group = Id::new();
        state.groups.insert(
            legacy_group,
            GroupView {
                id: legacy_group,
                owner,
                name: "Legacy".to_owned(),
                description: None,
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: Default::default(),
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: Some(Id::new()),
                archived: false,
                canvas: None,
                canvas_present: None,
                background: None,
                last_message_preview: None,
            },
        );
        assert!(
            validate_task_assignee_reason(&state, legacy_group, owner, None, TaskWriter::User)
                .is_ok()
        );
        assert!(
            validate_task_assignee_reason(&state, legacy_group, owner, None, TaskWriter::Bot)
                .is_ok()
        );

        // 3. Standalone Board: User may leave unassigned without claimants; Bot requires a live
        //    claimant that can post in the Board.
        let board_id = Id::new();
        state.boards.insert(
            board_id,
            BoardView {
                board: board_id,
                owner,
                name: "Board".to_owned(),
                description: None,
                claimants: vec![bot_read, Id::new()], // Read-only + deleted claimant: neither counts.
                tags: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                standalone: true,
                members: vec![
                    bot_grant(bot_post, GroupRole::Post),
                    bot_grant(bot_read, GroupRole::Read),
                ],
                everyone: None,
                archived: false,
                canvas: None,
                canvas_present: None,
                deleted_bots: Vec::new(),
            },
        );
        assert!(
            validate_task_assignee_reason(&state, board_id, owner, None, TaskWriter::User).is_ok()
        );
        let no_claimant_err =
            validate_task_assignee_reason(&state, board_id, owner, None, TaskWriter::Bot)
                .unwrap_err();
        assert!(no_claimant_err.contains(&format!("Worker ({bot_post})")));

        state
            .boards
            .get_mut(&board_id)
            .unwrap()
            .claimants
            .push(bot_post);
        assert!(
            validate_task_assignee_reason(&state, board_id, owner, None, TaskWriter::Bot).is_ok()
        );

        // 4. Chat or missing container refuses unassigned Tasks.
        assert!(
            validate_task_assignee_reason(&state, chat_id, owner, None, TaskWriter::User).is_err()
        );
        assert!(
            validate_task_assignee_reason(&state, Id::new(), owner, None, TaskWriter::User)
                .is_err()
        );
    }
}
