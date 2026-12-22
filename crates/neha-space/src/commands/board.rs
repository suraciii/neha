//! Board and Task commands.
//!
//! A Task belongs to a Group and one of its Threads. The Board scheduler picks
//! one idle Bot for a ready Task; the record keeps the claim and the Run
//! together so a replay never starts two Runs for one Task.

use neha::id::Id;
use neha::record::{
    Author, BoardArchived, BoardCanvasSaved, BoardCreated, BoardDeleted, BoardGrantRevoked,
    BoardGrantSet, BoardUpdated, EventDraft, EventKind, FileDeleted, GroupMemberRef,
    GroupPrincipal, GroupRole, TaskCreated, TaskState, TaskStateChanged, TaskUpdated,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{BoardView, CanvasView, HasGrants, State, StateAccess, TaskView};

use super::{
    CommandContext, CommandEnvelope, Outcome, append, json_error, read, recorded_outcome,
    replay_owned, store_error,
};

/// Builds the drafts that end every live participant of a settled Task claim.
///
/// The Board owns the claim and its cascade; this is the command-plane entry
/// the Bot layer calls, so no Bot module depends on the Board module directly.
pub(crate) fn claim_cascade_drafts(
    state: &neha_record::state::State,
    chain: &neha_record::state::TaskChain,
    pending_approvals: &std::collections::HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    crate::board::cascade_drafts(state, chain, pending_approvals)
}

/// Builds the cascade drafts while leaving `skip` Runs running.
pub(crate) fn claim_cascade_drafts_except(
    state: &neha_record::state::State,
    chain: &neha_record::state::TaskChain,
    skip: &std::collections::HashSet<Id>,
    pending_approvals: &std::collections::HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    crate::board::cascade_drafts_except(state, chain, skip, pending_approvals)
}

/// The retryable refusal of a write that needs a Task's whole claim.
///
/// The record does not hold every Run of the claim, so neither its
/// participants nor the Run that opened it can be named. Nothing is written:
/// a write on what could be found would stop only some of the participants,
/// or queue a delivery the reactor then refuses to bind.
pub(crate) fn claim_unreadable() -> ApiError {
    ApiError::unavailable("the Task's claim cannot be read from the record right now; try again")
}

/// Resolves one Task's claim, or refuses the write that needs it.
pub(crate) async fn resolve_claim(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    task: &TaskView,
) -> Result<neha_record::state::TaskChain, ApiError> {
    let chain = neha_record::state::task_chain::resolve(&store.reader(), state, task)
        .await
        .map_err(store_error)?;
    if !chain.is_complete() {
        return Err(claim_unreadable());
    }
    Ok(chain)
}

/// What a Task does with one finished child its own claim did not spawn.
///
/// The argument says whether the record names the child's parent as a claim
/// Run. A claim Run's child belongs to that claim - the ended claim's stays
/// unread - and a parent the record cannot name may belong to a cancelled
/// claim, so neither wakes as ordinary work. A child of an ordinary Run wakes
/// like any Chat or Group result, whatever Task lives beside it.
fn delivery_for_orphan(parent_is_claim: Option<bool>, excluded_runs: Vec<Id>) -> DeliveryDecision {
    match parent_is_claim {
        Some(false) => DeliveryDecision::Ordinary { excluded_runs },
        Some(true) | None => DeliveryDecision::Wait,
    }
}

/// Returns active main Runs in `(bot, child.chat, child.acting, thread)` that
/// belong to `chain` or a `BoardTask` origin, so ordinary delivery on a mixed
/// Thread never lets claim-lane work suppress an ordinary child's wake-up.
fn excluded_claim_runs(
    state: &neha_record::state::State,
    bot: Id,
    child: &neha_record::state::RunView,
    chain: &neha_record::state::task_chain::TaskChain,
) -> Vec<Id> {
    let thread = state.run_thread_id(child);
    let mut excluded: Vec<Id> = state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.subagent.is_none()
                && run.status.is_active()
                && state.run_thread_id(run) == thread
                && (run.origin == neha::record::RunOrigin::BoardTask
                    || chain.is_claim(run.id)
                    || run
                        .subagent_parent
                        .is_some_and(|parent| chain.is_claim(parent)))
        })
        .map(|run| run.id)
        .collect();
    excluded.sort_unstable();
    excluded
}

/// What the delivery queue does for one finished Subagent.
///
/// The queue holds the Bot's gate when it asks, so the decision and the write
/// that records it see the same record. The reply names no Run or Message the
/// caller has to assemble: a `Continue` names the binding Run the next delivery
/// Run continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryDecision {
    /// The child's Thread is not a live Board Task claim: use the ordinary rule,
    /// ignoring any active Runs in `excluded_runs` that belong to a Task claim.
    Ordinary { excluded_runs: Vec<Id> },
    /// Queue one delivery Run continuing this binding Run.
    Continue { parent: Id },
    /// Nothing to queue now: the claim is not ready, or this result is stale.
    Wait,
    /// The exhausted wake-up budget failed the Task; schedule this Group once
    /// the caller releases the Bot's gate.
    Settled { chat: Id },
}

fn group_read(state: &neha_record::state::State, group: Id, account: Id) -> Result<(), ApiError> {
    if state.is_threaded_container(group) && state.reads_container(group, account) {
        Ok(())
    } else {
        Err(ApiError::not_found("no such Group or Board"))
    }
}

fn group_post(state: &neha_record::state::State, group: Id, account: Id) -> Result<(), ApiError> {
    group_read(state, group, account)?;
    if state.container_archived(group) {
        return Err(ApiError::conflict("the Board is archived"));
    }
    if !state
        .container_role(group, account)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    {
        return Err(ApiError::forbidden("the User cannot post in the Group"));
    }
    Ok(())
}

/// Who is writing a Task's assignee, which decides whether an unassigned Task
/// on a Board without claimants is allowed and whether refusals list the
/// container's assignable Bots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskWriter {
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
fn validate_task_assignee_reason(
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

async fn load_task(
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

async fn tasks_for_groups_page(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: Vec<Id>,
    account: Id,
    after_task: Option<Id>,
    limit: Option<usize>,
) -> Result<Vec<TaskView>, ApiError> {
    let mut groups = groups;
    groups.sort_unstable();
    groups.dedup();
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        groups.retain(|group| {
            state.is_threaded_container(*group) && state.reads_container(*group, account)
        });
    }
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let mut tasks = store
        .reader()
        .tasks_page(&groups, after_task, limit)
        .await
        .map_err(store_error)?;
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    tasks.retain(|task| state.reads_container(task.group, account));
    Ok(tasks)
}

async fn tasks_for_groups(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: Vec<Id>,
    account: Id,
) -> Result<Vec<TaskView>, ApiError> {
    let mut tasks = tasks_for_groups_page(store, state, groups, account, None, None).await?;
    tasks.sort_by_key(|task| (task.created, task.task));
    Ok(tasks)
}

/// Lists the Tasks one Group's Board shows, after checking read access.
async fn tasks_for_group(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    account: Id,
) -> Result<Vec<neha_record::state::TaskView>, ApiError> {
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        group_read(&state, group, account)?;
    }
    tasks_for_groups(store, state, vec![group], account).await
}

/// The capabilities a bot-side Board write needs from the Run it works.
pub(crate) struct BoardWrite<'a> {
    pub(crate) store: &'a neha_record_sql::store::ProjectedStore,
    pub(crate) state: neha_record::state::StateRef<'a>,
    pub(crate) groups: &'a crate::commands::GroupLocks,
    pub(crate) runs: &'a neha_bot::run::RunQueue,
    /// Admits the write before it reads the revision it changes.
    pub(crate) plane: &'a crate::commands::plane::CommandPlane,
}

/// The Run acting on a Board, and who answers for it.
#[derive(Clone, Copy)]
pub(crate) struct BoardRun {
    pub(crate) bot: Id,
    pub(crate) run: Id,
    pub(crate) acting: Id,
}

/// The Bot Run creating a Task through a tool, and the provenance it passes.
#[derive(Clone, Copy)]
pub(crate) struct BotTaskOrigin {
    /// The Bot that creates the Task; its event author is `Author::Bot(bot)`.
    pub(crate) bot: Id,
    /// The verified User Message the Task came from, when one names it.
    pub(crate) origin_message: Option<Id>,
    /// Whether the creating Run had read external content.
    pub(crate) external_taint: bool,
}

pub(crate) async fn task_create(
    command: CommandEnvelope<'_>,
    group: Id,
    text: String,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
) -> Result<Outcome, ApiError> {
    create_task(command, group, text, assignee, tags, needs, None, None).await
}

/// Creates a Task from a Bot Run, recording the Bot as its author and carrying
/// the Run's external taint and verified source Message.
pub(crate) async fn task_create_from_bot(
    command: CommandEnvelope<'_>,
    group: Id,
    text: String,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
    origin: BotTaskOrigin,
) -> Result<Outcome, ApiError> {
    create_task(
        command,
        group,
        text,
        assignee,
        tags,
        needs,
        None,
        Some(origin),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn create_task(
    command: CommandEnvelope<'_>,
    group: Id,
    text: String,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
    source: Option<(Id, Id)>,
    bot_origin: Option<BotTaskOrigin>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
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
        let state = if needs.iter().all(|need| {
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
    let draft = |kind: EventKind, data: Value| {
        let draft = EventDraft::new(kind, author, data);
        if bot_origin.is_some() {
            draft.acting(account.id)
        } else {
            draft
        }
    };
    let mut drafts = vec![
        draft(EventKind::MessageAdded, seed),
        draft(
            EventKind::TaskCreated,
            serde_json::to_value(TaskCreated {
                task,
                group,
                root_message: message,
                owner: account.id,
                assignee,
                tags,
                needs,
                state,
                source_group: source.map(|(group, _)| group),
                source_message: source.map(|(_, message)| message),
                origin_message,
                external_taint,
            })
            .map_err(json_error)?,
        ),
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
    let queued = schedule_ready(context, group).await?;
    outcome.queued = queued;
    Ok(outcome)
}

pub(super) async fn task_promote(
    command: CommandEnvelope<'_>,
    message: Id,
    board: Option<Id>,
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
            board,
            projected_message.text,
            assignee,
            tags,
            needs,
            Some((group, message)),
            None,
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
        let state = if needs.iter().all(|need| {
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
    let mut drafts = vec![EventDraft::new(
        EventKind::TaskCreated,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    )];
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
    outcome.queued = schedule_container_locked(
        context.store,
        context.state,
        context.runs,
        group,
        context.config.limits.max_concurrent_runs_per_bot,
    )
    .await?;
    drop(_group_lock);
    Ok(outcome)
}

pub(super) async fn task_update(
    command: CommandEnvelope<'_>,
    task_id: Id,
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
        clear_assignee: clear_assignee.then_some(true),
        assignee,
        tags,
        needs,
    };
    let result = json!({"task": task_id});
    let mut drafts = vec![EventDraft::new(
        EventKind::TaskUpdated,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    )];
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

pub(super) async fn task_list(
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

pub(super) async fn task_show(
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
    {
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
    }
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
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn task_cancel(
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
        super::runs::release_ended_executions(context, &appended.events);
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![bot],
            events: appended.events,
        });
    }
}

pub(super) async fn task_reopen(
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

fn managed_board(state: &State, board: Id, user: Id) -> Result<&BoardView, ApiError> {
    let view = state
        .reads_board(board, user)
        .ok_or_else(|| ApiError::not_found("no such Board"))?;
    if !view.grants().can_manage(user) {
        return Err(ApiError::forbidden(
            "only a Board manager may change the Board",
        ));
    }
    Ok(view)
}

fn require_writable(board: &BoardView) -> Result<(), ApiError> {
    if board.archived {
        return Err(ApiError::conflict("the Board is archived"));
    }
    Ok(())
}

fn check_board_bot(state: &State, bot: Id, user: Id, shared: bool) -> Result<(), ApiError> {
    let bot = state
        .can_use_bot(bot, user)
        .ok_or_else(|| ApiError::invalid_argument("the User cannot use the Board Bot"))?;
    if shared && crate::model::personal::uses(state, bot) {
        return Err(ApiError::invalid_argument(
            "a Bot using a Personal Model cannot join a shared Board",
        ));
    }
    Ok(())
}

fn grant_draft(
    board: Id,
    actor: Id,
    principal: GroupPrincipal,
    role: GroupRole,
) -> Result<EventDraft, ApiError> {
    let data = BoardGrantSet {
        board,
        principal,
        role,
    };
    data.validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    Ok(EventDraft::new(
        EventKind::BoardGrantSet,
        Author::User(actor),
        serde_json::to_value(data).map_err(json_error)?,
    ))
}

async fn append_board_change(
    command: CommandEnvelope<'_>,
    drafts: Vec<EventDraft>,
    mut result: serde_json::Value,
    at: Option<neha::time::Timestamp>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    result["user"] = json!(account.id);
    let mut request = neha_record_sql::store::AppendRequest::new(command_id, fingerprint, drafts)
        .with_result(result.clone());
    if let Some(at) = at {
        request = request.with_at(at);
    }
    let appended = context.store.append(request).await.map_err(store_error)?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn board_create(
    command: CommandEnvelope<'_>,
    name: String,
    description: Option<String>,
    users: Vec<Id>,
    bots: Vec<Id>,
    claimants: Vec<Id>,
    tags: Vec<String>,
    public: bool,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let owner = command.account.id;
    // A management tool already holds this lock while it calls the handler.
    let _management = if context.management_held {
        None
    } else {
        Some(context.locks.management().await)
    };
    if let Some(outcome) = replay_owned(
        context.store,
        command.command_id,
        &command.fingerprint,
        command.account,
    )
    .await?
    {
        return Ok(outcome);
    }
    if name.trim().is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        return Err(ApiError::invalid_argument("a Board needs a bounded name"));
    }
    let description = super::check_description(description, false)?;
    let board = Id::new();
    let shared = public || users.iter().any(|user| *user != owner);
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if users.iter().any(|user| !state.users.contains_key(user)) {
            return Err(ApiError::invalid_argument("no such Board User"));
        }
        for bot in bots.iter().chain(&claimants) {
            check_board_bot(&state, *bot, owner, shared)?;
        }
    }
    let mut drafts = vec![EventDraft::new(
        EventKind::BoardCreated,
        Author::User(owner),
        serde_json::to_value(BoardCreated {
            board,
            owner,
            name,
            claimants,
            tags,
            standalone: true,
            description,
        })
        .map_err(json_error)?,
    )];
    let mut seen = HashSet::from([owner]);
    for id in users.into_iter().filter(|id| seen.insert(*id)) {
        drafts.push(grant_draft(
            board,
            owner,
            GroupPrincipal::User { id },
            GroupRole::Post,
        )?);
    }
    seen.clear();
    for id in bots.into_iter().filter(|id| seen.insert(*id)) {
        drafts.push(grant_draft(
            board,
            owner,
            GroupPrincipal::Bot { id },
            GroupRole::Post,
        )?);
    }
    if public {
        drafts.push(grant_draft(
            board,
            owner,
            GroupPrincipal::Everyone,
            GroupRole::Read,
        )?);
    }
    append_board_change(command, drafts, json!({"board": board}), None).await
}

pub(crate) async fn board_grant(
    command: CommandEnvelope<'_>,
    board: Id,
    principal: GroupPrincipal,
    role: Option<GroupRole>,
) -> Result<Outcome, ApiError> {
    board_grant_inner(command, board, principal, role, None).await
}

/// Grants Post to one User as an accepted invitation's landing.
///
/// The archived-Board and existing-Grant guards run under the same Board and
/// Group locks as the write, so a concurrent archive or role change cannot
/// land a Post Grant on an archived Board or replace a higher role.
pub(crate) async fn board_grant_landing(
    command: CommandEnvelope<'_>,
    board: Id,
    invitee: Id,
) -> Result<Outcome, ApiError> {
    board_grant_inner(
        command,
        board,
        GroupPrincipal::User { id: invitee },
        Some(GroupRole::Post),
        Some(invitee),
    )
    .await
}

async fn board_grant_inner(
    command: CommandEnvelope<'_>,
    board: Id,
    principal: GroupPrincipal,
    role: Option<GroupRole>,
    landing_invitee: Option<Id>,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let actor = command.account.id;
    // A management tool already holds this lock while it calls the handler.
    let _management = if context.management_held {
        None
    } else {
        Some(context.locks.management().await)
    };
    let _group = context.locks.groups().lock_many(&[board]).await;
    if let Some(mut outcome) = replay_owned(
        context.store,
        command.command_id,
        &command.fingerprint,
        command.account,
    )
    .await?
    {
        // The command committed but its follow-up scheduling may have failed
        // before the client saw the answer. A retry repeats that tail so a
        // ready Task is still woken.
        drop(_group);
        outcome.queued = schedule_ready(context, board).await?;
        return Ok(outcome);
    }
    let was_shared;
    let draft = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = managed_board(&state, board, actor)?;
        was_shared = view.grants().is_shared();
        // An archived Board still accepts revocations, but not new Grants or
        // role changes; the guard sits under the same locks as the write.
        if view.archived && role.is_some() {
            return Err(ApiError::conflict("the Board is archived"));
        }
        if let Some(invitee) = landing_invitee
            && (view.owner == invitee || view.grants().can_post(invitee))
        {
            return Err(ApiError::conflict(
                "the invitee already holds this Board's Post role or higher",
            ));
        }
        if principal == (GroupPrincipal::User { id: view.owner }) {
            return Err(ApiError::invalid_argument(
                "the Board Owner's role is implicit",
            ));
        }
        if let Some(role) = role {
            match principal {
                GroupPrincipal::Bot { id } => {
                    check_board_bot(&state, id, actor, view.grants().is_shared())?
                }
                GroupPrincipal::User { id } if !state.users.contains_key(&id) => {
                    return Err(ApiError::invalid_argument("no such Board User"));
                }
                // A solo Board holding a Personal Model Bot may gain another
                // human member: the Bot keeps working in the owner's 1:1
                // Chat, while its Runs in the now shared Board are refused at
                // the container boundary. Adding a Bot itself to a shared
                // Board still passes `check_board_bot`, and sharing the Bot
                // itself stays `bot_set_access`'s refusal.
                GroupPrincipal::User { .. } | GroupPrincipal::Everyone => {}
            }
            grant_draft(board, actor, principal, role)?
        } else {
            let held = match principal.as_member() {
                Some(member) => view.members.iter().any(|grant| grant.member == member),
                None => view.everyone.is_some(),
            };
            if !held {
                return Err(ApiError::invalid_argument(
                    "the principal holds no Board Grant",
                ));
            }
            EventDraft::new(
                EventKind::BoardGrantRevoked,
                Author::User(actor),
                serde_json::to_value(BoardGrantRevoked { board, principal }).map_err(json_error)?,
            )
        }
    };
    let mut outcome =
        append_board_change(command, vec![draft], json!({"board": board}), None).await?;
    // A solo Board that just became shared ends the background processes its
    // Bots kept on Granted Computers; Home Computer processes keep running.
    if role.is_some()
        && !was_shared
        && matches!(
            principal,
            GroupPrincipal::User { .. } | GroupPrincipal::Everyone
        )
        && context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .boards
            .get(&board)
            .is_some_and(|view| view.grants().is_shared())
    {
        crate::commands::computers::stop_granted_computer_background_processes(context, board)
            .await;
    }
    // A revoked Board Grant must not leave the affected background processes
    // running in a Conversation their User (or Bot) can no longer act in.
    if role.is_none()
        && let Some(cleanup) = crate::commands::bots::background_cleanup(context)
    {
        // A User whose explicit Grant is revoked still posts through a
        // Board-wide Post Grant; only a User who reaches Post solely through
        // the removed Grant loses their background processes.
        let everyone_post = context
            .state
            .read()
            .ok()
            .and_then(|state| state.boards.get(&board).cloned())
            .is_some_and(|view| {
                view.everyone
                    .is_some_and(|role| role.includes(GroupRole::Post))
            });
        match principal {
            GroupPrincipal::User { id } if !everyone_post => cleanup.chat_acting(board, id).await,
            GroupPrincipal::User { .. } => {}
            GroupPrincipal::Bot { id } => cleanup.chat_bot(board, id).await,
            GroupPrincipal::Everyone => {
                let keep = context.state.read().ok().and_then(|state| {
                    let view = state.boards.get(&board)?;
                    let mut keep: HashSet<Id> = view
                        .members
                        .iter()
                        .filter_map(|grant| match grant.member {
                            GroupMemberRef::User { id } if grant.role.includes(GroupRole::Post) => {
                                Some(id)
                            }
                            _ => None,
                        })
                        .collect();
                    keep.insert(view.owner);
                    Some(keep)
                });
                if let Some(keep) = keep {
                    cleanup.chat_except(board, &keep).await;
                }
            }
        }
    }
    // Lowering a Grant to Read also lowers the authority its holder had to
    // start work here. End their background processes and sealed launch rules,
    // while keeping a User who still posts through Everyone and explicit Post
    // holders / the Owner.
    if role.is_some_and(|role| !role.includes(GroupRole::Post))
        && let Some(cleanup) = crate::commands::bots::background_cleanup(context)
    {
        match principal {
            GroupPrincipal::User { id } => {
                let everyone_post = context.state.read().ok().is_some_and(|state| {
                    state.boards.get(&board).is_some_and(|view| {
                        view.everyone
                            .is_some_and(|role| role.includes(GroupRole::Post))
                    })
                });
                if !everyone_post {
                    cleanup.chat_acting(board, id).await;
                }
            }
            GroupPrincipal::Bot { id } => cleanup.chat_bot(board, id).await,
            GroupPrincipal::Everyone => {
                let keep = context.state.read().ok().and_then(|state| {
                    let view = state.boards.get(&board)?;
                    let mut keep: HashSet<Id> = view
                        .members
                        .iter()
                        .filter_map(|grant| match grant.member {
                            GroupMemberRef::User { id } if grant.role.includes(GroupRole::Post) => {
                                Some(id)
                            }
                            _ => None,
                        })
                        .collect();
                    keep.insert(view.owner);
                    Some(keep)
                });
                if let Some(keep) = keep {
                    cleanup.chat_except(board, &keep).await;
                }
            }
        }
    }
    // A new Grant or claimant makes an already ready Task runnable. Waiting
    // for the next unrelated commit would leave it ready indefinitely, so the
    // Board is scheduled once its lock is released.
    drop(_group);
    outcome.queued = schedule_ready(context, board).await?;
    Ok(outcome)
}

/// The caller holds the Board lock. Fence each Bot before re-reading its
/// active Runs and bound Tasks so neither an active child nor a deferred
/// delivery can escape its parent's archive or deletion.
async fn stop_board_and_append(
    command: CommandEnvelope<'_>,
    board: Id,
    task_state: TaskState,
    changes: Vec<EventDraft>,
) -> Result<(Outcome, Vec<Id>), ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    // Query Subagent Runs from the projection before taking Bot locks so any
    // finished-but-undelivered child whose parent already left Hot is fenced
    // behind its Bot's admit and gate.
    let subagent_bots = context
        .store
        .reader()
        .subagent_runs(neha_record_sql::store::read::SubagentQuery {
            chat: Some(board),
            ..Default::default()
        })
        .await
        .map_err(store_error)?
        .runs
        .into_iter()
        .map(|run| run.bot)
        .collect::<Vec<_>>();
    let bots = {
        let initial_bound = context
            .store
            .reader()
            .bound_tasks(Some(board), None)
            .await
            .map_err(store_error)?;
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut bots = state
            .chat_all_active_runs(board)
            .into_iter()
            .map(|run| run.bot)
            .collect::<std::collections::BTreeSet<_>>();
        bots.extend(subagent_bots);
        bots.extend(
            state
                .runs
                .values()
                .filter(|run| run.chat == board && run.subagent.is_some() && !run.delivered)
                .map(|run| run.bot),
        );
        for task in &initial_bound {
            if let Some(bot) = task.claimed_by {
                bots.insert(bot);
            }
            if let Some(bot) = task
                .active_run
                .and_then(|run| state.runs.get(&run).map(|run| run.bot))
            {
                bots.insert(bot);
            }
        }
        if let Some(view) = state.boards.get(&board).filter(|view| view.standalone) {
            bots.extend(view.members.iter().filter_map(|grant| match grant.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            }));
            bots.extend(view.claimants.iter().copied());
        }
        bots.retain(|bot| state.bots.contains_key(bot));
        bots
    };
    let mut admits = Vec::new();
    let mut gates = Vec::new();
    for bot in &bots {
        admits.push(context.runs.admit(*bot).await);
    }
    for bot in bots {
        gates.push(context.runs.gate(bot).await);
    }
    let mut bound_tasks: Vec<Id> = context
        .store
        .reader()
        .bound_tasks(Some(board), None)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| task.task)
        .collect();
    bound_tasks.sort_unstable();
    let runs = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs = state
            .chat_all_active_runs(board)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        runs
    };
    let mut drafts = Vec::new();
    // Explicitly transition every Claimed/Blocked Task before cancelling its
    // active Runs so the commit reactor never treats a cancelled deferred
    // Subagent as zero remaining children of a succeeded parent Run.
    for task in bound_tasks {
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account.id),
            serde_json::to_value(TaskStateChanged {
                task,
                state: task_state,
                run: None,
                bot: None,
                by: account.id,
                reason: None,
            })
            .map_err(json_error)?,
        ));
    }
    for run in &runs {
        drafts.extend(super::stop_end_events(context, run).await?);
    }
    drafts.extend(changes);
    let result = json!({"board": board, "user": account.id});
    let appended = super::append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return Ok((
            recorded_outcome(context.store, command_id).await?,
            Vec::new(),
        ));
    }
    super::runs::release_ended_executions(context, &appended.events);
    // An archived or deleted Board keeps no background process: its Thread is
    // no longer addressable, so a surviving process could never wake anyone.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.chat(board).await;
    }
    // Cancelling Queued Main Runs frees concurrency slots for those Bots on
    // other Boards. Running Runs wake via their pump's `Finished::Cancelled`
    // settlement, while Queued Runs have no live pump settlement.
    let mut freed_bots: Vec<Id> = runs
        .iter()
        .filter(|run| run.subagent.is_none() && run.status == neha_record::state::RunStatus::Queued)
        .map(|run| run.bot)
        .collect();
    freed_bots.sort_unstable();
    freed_bots.dedup();
    Ok((
        Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: Vec::new(),
            events: appended.events,
        },
        freed_bots,
    ))
}

/// Offers each freed Bot any Ready Tasks across its other open containers.
///
/// Callers MUST drop any held container, admit, or gate locks before calling
/// this so global lock ordering (`groups -> admit -> gate`) is preserved.
pub(crate) async fn schedule_freed_bots(context: &CommandContext<'_>, bots: &[Id]) -> Vec<Id> {
    let mut queued = Vec::new();
    for &bot in bots {
        if let Ok(extra) = schedule_for_bot(
            context.store,
            context.state,
            context.locks.groups(),
            context.runs,
            bot,
            context.config.limits.max_concurrent_runs_per_bot,
        )
        .await
        {
            queued.extend(extra);
        }
    }
    queued
}

pub(crate) async fn board_archive(
    command: CommandEnvelope<'_>,
    board: Id,
    archived: bool,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let _group = context.locks.groups().lock_many(&[board]).await;
    if let Some(mut outcome) = replay_owned(
        context.store,
        command.command_id,
        &command.fingerprint,
        command.account,
    )
    .await?
    {
        // A restore committed its event before scheduling; a retry repeats the
        // scheduling tail instead of returning a recorded, unwoken answer.
        if !archived {
            drop(_group);
            outcome.queued = schedule_ready(context, board).await?;
        }
        return Ok(outcome);
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        managed_board(&state, board, command.account.id)?;
    }
    let draft = EventDraft::new(
        EventKind::BoardArchived,
        Author::User(command.account.id),
        serde_json::to_value(BoardArchived { board, archived }).map_err(json_error)?,
    );
    if archived {
        let (mut outcome, freed_bots) =
            stop_board_and_append(command, board, TaskState::Ready, vec![draft]).await?;
        drop(_group);
        outcome
            .queued
            .extend(schedule_freed_bots(context, &freed_bots).await);
        return Ok(outcome);
    }
    let mut outcome =
        append_board_change(command, vec![draft], json!({"board": board}), None).await?;
    // Restoration already holds the container lock; no second scheduler is needed.
    outcome.queued = schedule_container_locked(
        context.store,
        context.state,
        context.runs,
        board,
        context.config.limits.max_concurrent_runs_per_bot,
    )
    .await?;
    Ok(outcome)
}

pub(crate) async fn board_canvas_save(
    command: CommandEnvelope<'_>,
    board: Id,
    expected_revision: u64,
    content: String,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let _group = context.locks.groups().lock_many(&[board]).await;
    if let Some(outcome) = replay_owned(
        context.store,
        command.command_id,
        &command.fingerprint,
        command.account,
    )
    .await?
    {
        return Ok(outcome);
    }
    let save = BoardCanvasSaved {
        board,
        doc: None,
        revision: expected_revision
            .checked_add(1)
            .ok_or_else(|| ApiError::conflict("the Canvas revision is exhausted"))?,
        content,
    };
    save.validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_board(board, command.account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        require_writable(view)?;
        if !state.can_save_board_canvas(board, Author::User(command.account.id), None) {
            return Err(ApiError::forbidden("only a writer saves the Board Canvas"));
        }
        let revision = view.canvas.as_ref().map_or(0, |canvas| canvas.revision);
        if revision != expected_revision {
            return Err(ApiError::conflict(format!(
                "the Canvas is at revision {revision}, expected {expected_revision}"
            )));
        }
    }
    let at = context.expiry.clock().now();
    let author = Author::User(command.account.id);
    let draft = EventDraft::new(
        EventKind::BoardCanvasSaved,
        author,
        serde_json::to_value(&save).map_err(json_error)?,
    );
    let result = json!(super::responses::GroupCanvasSaveResult {
        canvas: CanvasView {
            revision: save.revision,
            content: save.content,
            updated_at: at,
            updated_by: author,
        },
        user: command.account.id,
    });
    append_board_change(command, vec![draft], result, Some(at)).await
}

pub(crate) async fn board_file_delete(
    command: CommandEnvelope<'_>,
    board: Id,
    file: Id,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let _group = context.locks.groups().lock_many(&[board]).await;
    if let Some(outcome) = replay_owned(
        context.store,
        command.command_id,
        &command.fingerprint,
        command.account,
    )
    .await?
    {
        return Ok(outcome);
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_board(board, command.account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        require_writable(view)?;
    }
    let existing = context
        .store
        .reader()
        .files_in_scope(board, vec![file])
        .await
        .map_err(store_error)?
        .remove(&file)
        .ok_or_else(|| ApiError::not_found("no such File"))?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_board(board, command.account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        require_writable(view)?;
        if !state.can_delete_board_file(board, existing.author, command.account.id) {
            return Err(ApiError::forbidden(
                "only the uploader or a Board manager removes a Library File",
            ));
        }
    }
    let draft = EventDraft::new(
        EventKind::FileDeleted,
        Author::User(command.account.id),
        serde_json::to_value(FileDeleted { file, chat: board }).map_err(json_error)?,
    );
    let result = json!(super::responses::BoardFileDeleteResult { board, file });
    append_board_change(command, vec![draft], result, None).await
}

pub(crate) async fn board_update(
    command: CommandEnvelope<'_>,
    board: Id,
    name: Option<String>,
    claimants: Option<Vec<Id>>,
    tags: Option<Vec<String>>,
    description: Option<String>,
    clear_description: bool,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    // A management tool already holds this lock while it calls the handler.
    let _management = if context.management_held {
        None
    } else {
        Some(context.locks.management().await)
    };
    let _group = context.locks.groups().lock_many(&[board]).await;
    if let Some(mut outcome) =
        replay_owned(context.store, command_id, &fingerprint, account).await?
    {
        // The command committed but its follow-up scheduling may have failed
        // before the client saw the answer. A retry repeats that tail so a
        // ready Task is still woken.
        drop(_group);
        outcome.queued = schedule_ready(context, board).await?;
        return Ok(outcome);
    }
    if name.is_none()
        && claimants.is_none()
        && tags.is_none()
        && description.is_none()
        && !clear_description
    {
        return Err(ApiError::invalid_argument(
            "a Board update changes its name, description, claimants, or tags",
        ));
    }
    let description = super::check_description(description, clear_description)?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .boards
            .get(&board)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        if view.standalone {
            managed_board(&state, board, account.id)?;
            for bot in claimants.iter().flatten() {
                check_board_bot(&state, *bot, account.id, view.grants().is_shared())?;
            }
        } else if view.owner != account.id {
            return Err(ApiError::forbidden("only the Board owner changes it"));
        }
    }
    let mut result = json!({"board": board});
    // A recorded command is replayable only when its result names its owner.
    result["user"] = json!(account.id);
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::BoardUpdated,
            Author::User(account.id),
            serde_json::to_value(BoardUpdated {
                board,
                name,
                claimants,
                tags,
                description,
                clear_description,
            })
            .map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        let mut outcome = recorded_outcome(context.store, command_id).await?;
        drop(_group);
        outcome.queued = schedule_ready(context, board).await?;
        return Ok(outcome);
    }
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    // A changed claimant set or tag filter can make an already ready Task
    // runnable. Scheduling happens once the Board lock is released.
    drop(_group);
    outcome.queued = schedule_ready(context, board).await?;
    Ok(outcome)
}

pub(crate) async fn board_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    board: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // The reducer clears only references that still point to this Board, never
    // a replacement made after this read.
    let group_ids = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .groups
            .keys()
            .copied()
            .chain([board])
            .collect::<Vec<_>>()
    };
    let _group_locks = context.locks.groups().lock_many(&group_ids).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (owner, groups, members, was_public) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .boards
            .get(&board)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        if view.owner != account.id {
            return Err(ApiError::forbidden("only the Board owner deletes it"));
        }
        let groups = state
            .groups
            .values()
            .filter(|group| group.board_id == Some(board))
            .map(|group| group.id)
            .collect::<Vec<_>>();
        let members = if view.standalone {
            view.grants().user_ids()
        } else {
            Vec::new()
        };
        (view.owner, groups, members, view.everyone.is_some())
    };
    let deletion = EventDraft::new(
        EventKind::BoardDeleted,
        Author::User(account.id),
        serde_json::to_value(BoardDeleted {
            board,
            owner: Some(owner),
            groups,
            members,
            was_public,
        })
        .map_err(json_error)?,
    );
    let (mut outcome, freed_bots) = stop_board_and_append(
        CommandEnvelope {
            context,
            account,
            command_id,
            fingerprint,
        },
        board,
        TaskState::Canceled,
        vec![deletion],
    )
    .await?;
    drop(_group_locks);
    outcome
        .queued
        .extend(schedule_freed_bots(context, &freed_bots).await);
    Ok(outcome)
}

/// Strips the Board's Canvas body for list responses while setting `canvas_present`.
pub(crate) fn listed_board(mut board: BoardView) -> BoardView {
    if board.standalone {
        board.canvas_present = Some(
            board
                .canvas
                .as_ref()
                .is_some_and(|canvas| !canvas.content.trim().is_empty()),
        );
    }
    board.canvas = None;
    board
}

pub(super) fn board_list(
    context: &CommandContext<'_>,
    account: &Account,
    archived: bool,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let mut boards = state
            .boards
            .values()
            .filter(|board| board.archived == archived)
            .filter(|board| crate::board::readable(state, board, account.id, account.administers()))
            .cloned()
            .map(listed_board)
            .collect::<Vec<_>>();
        boards.sort_by_key(|board| (board.created, board.board));
        Ok(json!(boards))
    })
}

pub(super) fn board_show(
    context: &CommandContext<'_>,
    account: &Account,
    board: Id,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let mut board = state
            .boards
            .get(&board)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        if !crate::board::readable(state, &board, account.id, account.administers()) {
            return Err(ApiError::not_found("no such Board"));
        }
        if board.standalone {
            board.canvas_present = Some(
                board
                    .canvas
                    .as_ref()
                    .is_some_and(|canvas| !canvas.content.trim().is_empty()),
            );
        }
        Ok(json!(board))
    })
}

/// Claims ready Tasks for eligible Bots and records each claim with its Run.
async fn schedule_ready(context: &CommandContext<'_>, group: Id) -> Result<Vec<Id>, ApiError> {
    schedule_container(
        context.store,
        context.state,
        context.locks.groups(),
        context.runs,
        group,
        context.config.limits.max_concurrent_runs_per_bot,
    )
    .await
}

/// A Thread belongs to either a Group or a standalone Board. Both serialize
/// claims, membership changes and sends under the same container lock.
pub(crate) async fn schedule_container(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &neha_bot::run::RunQueue,
    group: Id,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    if take_schedule_failure(group) {
        return Err(ApiError::unavailable(
            "the Board schedule did not run; retry the command",
        ));
    }
    let _group_lock = groups.lock_many(&[group]).await;
    schedule_container_locked(store, state, runs, group, max_concurrent_runs).await
}

/// Returns `(lane_active, total_active_lanes)` for `bot` in `group`:
/// - `lane_active`: how many `queued` or `running` Main Runs `bot` currently
///   holds in `group` (`0` means this container's lane is idle).
/// - `total_active_lanes`: how many distinct Conversations currently hold a
///   `queued` or `running` Main Run of `bot` (waiting Runs and Subagents are
///   excluded).
async fn bot_main_load(
    store: &neha_record_sql::store::ProjectedStore,
    bot: Id,
    group: Id,
) -> Result<(u64, usize), ApiError> {
    let active = store
        .reader()
        .active_main_runs(bot)
        .await
        .map_err(store_error)?;
    let mut lane_active = 0_u64;
    let mut chats = HashSet::new();
    for entry in active {
        if entry.chat == group {
            lane_active += 1;
        }
        chats.insert(entry.chat);
    }
    Ok((lane_active, chats.len()))
}

/// Returns how many distinct Conversations currently hold an active Main Run
/// of `bot`.
async fn bot_active_main_lanes(
    store: &neha_record_sql::store::ProjectedStore,
    bot: Id,
) -> Result<HashSet<Id>, ApiError> {
    let active = store
        .reader()
        .active_main_runs(bot)
        .await
        .map_err(store_error)?;
    Ok(active.into_iter().map(|entry| entry.chat).collect())
}

/// Offers one Bot the Ready Tasks it may claim whenever a lane or concurrency
/// slot opens up.
///
/// A Task can turn Ready while its Bot is busy in the same container or at its
/// per-Bot concurrency cap elsewhere; no later event in the Task's container
/// wakes it. This pass visits open containers where the Bot's lane is idle and
/// it is a Ready Task's assignee or a claimant, oldest Ready Task first, until
/// the Bot reaches `max_concurrent_runs`. Each container is scheduled under its
/// own lock, never two at once.
pub(crate) async fn schedule_for_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &neha_bot::run::RunQueue,
    bot: Id,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    let containers = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if !state.bots.contains_key(&bot) {
            return Ok(Vec::new());
        }
        open_containers(&state, |id| {
            state
                .bot_container_role(id, bot)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        })
    };
    if containers.is_empty() {
        return Ok(Vec::new());
    }
    let active_lanes = bot_active_main_lanes(store, bot).await?;
    if active_lanes.len() >= max_concurrent_runs as usize {
        return Ok(Vec::new());
    }
    let candidate_containers: Vec<Id> = containers
        .into_iter()
        .filter(|id| !active_lanes.contains(id))
        .collect();
    if candidate_containers.is_empty() {
        return Ok(Vec::new());
    }
    let ready = store
        .reader()
        .tasks_for_groups(&candidate_containers, true)
        .await
        .map_err(store_error)?;
    let targets = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        for task in &ready {
            let candidate = match task.assignee {
                Some(assignee) => assignee == bot,
                None => container_board(&state, task.group)
                    .is_some_and(|board| board.claimants.contains(&bot)),
            };
            if candidate && seen.insert(task.group) {
                targets.push(task.group);
            }
        }
        targets
    };
    let mut queued = Vec::new();
    let mut occupied = active_lanes.len();
    for container in targets {
        let claimed =
            schedule_container(store, state, groups, runs, container, max_concurrent_runs).await?;
        let mine = claimed.contains(&bot);
        queued.extend(claimed);
        if mine {
            occupied += 1;
            if occupied >= max_concurrent_runs as usize {
                break;
            }
        }
    }
    Ok(queued)
}

/// Schedules every open container that holds a Ready, unbound Task.
///
/// A restart loses the passes that were due when the Space stopped; this one
/// sweep after start-up reconciliation puts those Tasks back in reach.
pub(crate) async fn schedule_ready_containers(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &neha_bot::run::RunQueue,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    let containers = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        open_containers(&state, |_| true)
    };
    if containers.is_empty() {
        return Ok(Vec::new());
    }
    let mut ready = store
        .reader()
        .tasks_for_groups(&containers, true)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| task.group)
        .collect::<Vec<_>>();
    ready.sort_unstable();
    ready.dedup();
    let mut queued = Vec::new();
    for container in ready {
        queued.extend(
            schedule_container(store, state, groups, runs, container, max_concurrent_runs).await?,
        );
    }
    Ok(queued)
}

/// The unarchived Groups and standalone Boards `keep` admits.
fn open_containers(state: &State, keep: impl Fn(Id) -> bool) -> Vec<Id> {
    state
        .groups
        .keys()
        .copied()
        .chain(
            state
                .boards
                .values()
                .filter(|board| board.standalone && !board.archived)
                .map(|board| board.board),
        )
        .filter(|id| keep(*id))
        .collect()
}

/// The Board whose claimants a container's unassigned Tasks wait for: a
/// standalone Board itself, or a Group's legacy attached Board.
fn container_board(state: &State, container: Id) -> Option<&BoardView> {
    match state.container_kind(container)? {
        neha_record::state::ContainerKind::Board => state.boards.get(&container),
        neha_record::state::ContainerKind::Group => state
            .groups
            .get(&container)?
            .board_id
            .and_then(|board| state.boards.get(&board)),
        neha_record::state::ContainerKind::Chat => None,
    }
}

/// The one Board whose next scheduling pass a test makes fail.
#[cfg(feature = "test-support")]
static FAILED_SCHEDULE: std::sync::Mutex<Option<Id>> = std::sync::Mutex::new(None);

/// Makes the next scheduling pass of one Board fail, so a test can prove a
/// committed command still wakes a ready Task when its retry runs.
#[cfg(feature = "test-support")]
pub(crate) fn fail_board_schedule_for_test(board: Id) {
    *FAILED_SCHEDULE.lock().expect("board schedule failure lock") = Some(board);
}

fn take_schedule_failure(board: Id) -> bool {
    #[cfg(feature = "test-support")]
    {
        let mut pending = FAILED_SCHEDULE.lock().expect("board schedule failure lock");
        if *pending == Some(board) {
            *pending = None;
            return true;
        }
    }
    let _ = board;
    false
}

/// Claims ready Tasks while the caller already holds the container lock.
async fn schedule_container_locked(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    runs: &neha_bot::run::RunQueue,
    group: Id,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    // An archived Board can still have ready Tasks from before the archive.
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if !state.is_threaded_container(group) || state.container_archived(group) {
            return Ok(Vec::new());
        }
    }
    let mut queued = Vec::new();
    let ready_tasks = store
        .reader()
        .tasks_for_groups(&[group], true)
        .await
        .map_err(store_error)?;
    let mut candidates = ready_tasks.into_iter().map(Some).collect::<Vec<_>>();
    loop {
        let (index, task_id, bots) = {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            // A Board's own Tasks never borrow an attached Group's Grants.
            let (board, standalone) = match state.container_kind(group) {
                Some(neha_record::state::ContainerKind::Group) => (
                    state.groups[&group]
                        .board_id
                        .and_then(|id| state.boards.get(&id)),
                    false,
                ),
                Some(neha_record::state::ContainerKind::Board) => (state.boards.get(&group), true),
                Some(neha_record::state::ContainerKind::Chat) | None => break,
            };
            if board.is_some_and(|view| view.archived) {
                break;
            }
            let mut candidate = None;
            for (index, task) in candidates.iter().enumerate() {
                let Some(task) = task else {
                    continue;
                };
                if !state
                    .container_role(group, task.owner)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                {
                    continue;
                }
                let matches_tags = board.is_some_and(|board| {
                    board.tags.is_empty() || task.tags.iter().any(|tag| board.tags.contains(tag))
                });
                // An assignee was chosen by a User and runs whatever its
                // labels. Only the Board's own candidates follow the tag
                // filter, and a legacy attached Board keeps that filter too.
                let assigned = task.assignee.is_some();
                let mut bots = if let Some(assignee) = task.assignee {
                    vec![assignee]
                } else if let Some(board) = board.filter(|_| matches_tags) {
                    board.claimants.clone()
                } else {
                    Vec::new()
                };
                bots.sort_unstable();
                bots.dedup();
                bots.retain(|bot| {
                    (assigned
                        || !standalone
                        || board.is_some_and(|view| view.claimants.contains(bot)))
                        && state.bots.contains_key(bot)
                        && state
                            .bot_container_role(group, *bot)
                            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                });
                if !bots.is_empty() {
                    candidate = Some((index, task.task, bots));
                    break;
                }
            }
            match candidate {
                Some(candidate) => candidate,
                None => break,
            }
        };
        // A Bot is eligible for this container when its lane in `group` is
        // idle and its total active Main lanes are below `max_concurrent_runs`.
        // Spread work across multiple claimants by trying eligible Bots in
        // ascending `(total_lanes, bot)` order; if the top claimant concurrently
        // became busy before `admit`, try the next idle eligible claimant
        // instead of abandoning the Task for this pass.
        let mut ranked: Vec<(usize, Id)> = Vec::new();
        for bot in bots {
            let (lane_active, total_lanes) = bot_main_load(store, bot, group).await?;
            if lane_active == 0 && total_lanes < max_concurrent_runs as usize {
                ranked.push((total_lanes, bot));
            }
        }
        ranked.sort_unstable();
        if ranked.is_empty() {
            // Every eligible Bot either holds this container's lane or is at
            // its concurrency limit; try the next ready Task and let a later
            // pass claim this one.
            candidates[index] = None;
            continue;
        }
        let mut claimed = false;
        for (_, bot) in ranked {
            let _admit = runs.admit(bot).await;
            let (lane_active, total_lanes) = bot_main_load(store, bot, group).await?;
            let current_task = store
                .reader()
                .task_by_id(task_id)
                .await
                .map_err(store_error)?;
            let task_owner = match candidates[index].as_ref() {
                Some(task) => task.owner,
                None => break,
            };
            let (task_gone, bot_ready) = {
                let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
                let task_gone = !current_task
                    .as_ref()
                    .is_some_and(|task| task.state == TaskState::Ready && task.active_run.is_none())
                    // Admission can wait. Recheck the archive bit before committing the Run.
                    || state.container_archived(group);
                let bot_ready = !task_gone
                    && state.can_act_in_conversation(group, bot, task_owner)
                    && state.bots.contains_key(&bot)
                    && lane_active == 0
                    && total_lanes < max_concurrent_runs as usize;
                (task_gone, bot_ready)
            };
            if task_gone {
                break;
            }
            if !bot_ready {
                continue;
            }
            let task = candidates[index]
                .take()
                .ok_or_else(|| ApiError::internal("the Board candidate disappeared"))?;
            let run = Id::new();
            let command = Id::new();
            let position = lane_active
                .checked_add(1)
                .and_then(|position| u32::try_from(position).ok())
                .ok_or_else(|| ApiError::internal("too many runs are active"))?;
            let result = json!({
                "task": task_id,
                "run": run,
                "bot": bot,
                "position": position,
            });
            // A Task created in a Run that read external content passes its taint
            // to the claiming Run, so the Run starts external from enqueue on.
            let tainted = store
                .reader()
                .task_created_origin(task_id)
                .await
                .map_err(store_error)?
                .is_some_and(|origin| origin.external_taint);
            let mut queued_event = json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "message": task.root_message,
                "command": command,
                "settles_command": false,
                "allow_silent": false,
                "origin": "board_task",
            });
            if tainted {
                queued_event["external_taint"] = json!(true);
            }
            let appended = append(
                store,
                command,
                format!("board.claim:{command}"),
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(bot),
                        serde_json::to_value(TaskStateChanged {
                            task: task_id,
                            state: TaskState::Claimed,
                            run: Some(run),
                            bot: Some(bot),
                            by: task.owner,
                            reason: None,
                        })
                        .map_err(json_error)?,
                    )
                    .acting(task.owner),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued_event)
                        .acting(task.owner),
                ],
                Some(result),
                None,
            )
            .await?;
            if !appended.existing {
                queued.push(bot);
            }
            claimed = true;
            break;
        }
        if !claimed {
            candidates[index] = None;
        }
    }
    Ok(queued)
}

/// How a Bot's Task write identifies and formats its result.
enum BotTaskWriteMode<'a> {
    /// `task_create`: a single Task with a fresh command id.
    Single,
    /// `task_plan`: 1..=`MAX_TASK_PLAN_TASKS` Tasks keyed by `(run, call)` for
    /// idempotent replay.
    Plan { call: &'a str },
}

fn plan_item_error(
    mode: &BotTaskWriteMode<'_>,
    index: usize,
    key: Option<&str>,
    field: &str,
    reason: impl std::fmt::Display,
) -> ApiError {
    match mode {
        BotTaskWriteMode::Single => ApiError::invalid_argument(reason.to_string()),
        BotTaskWriteMode::Plan { .. } => {
            let label = match key.map(str::trim).filter(|key| !key.is_empty()) {
                Some(key) => format!("tasks[{index}] ({key})"),
                None => format!("tasks[{index}]"),
            };
            ApiError::invalid_argument(format!("{label}: {field}: {reason}"))
        }
    }
}

/// Validates and writes one or more Tasks from a Bot Run in a single append,
/// then schedules the container once.
///
/// Both `task_create` and `task_plan` go through this path so assignee,
/// dependency, cycle, and provenance rules live in one place.
async fn write_bot_tasks(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    mode: BotTaskWriteMode<'_>,
    tasks: Vec<neha_loop::tools::PlannedTask>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    let gate = runs.gate(bot).await;
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let live = state
            .runs
            .get(&run)
            .is_some_and(|run| run.status.is_active());
        if !live {
            return Err(ApiError::conflict("the Run already ended"));
        }
    }
    let (command, fingerprint) = match mode {
        BotTaskWriteMode::Single => {
            let command = Id::new();
            (command, format!("board.tool.create:{command}"))
        }
        BotTaskWriteMode::Plan { call } => {
            let command = Id::from_deterministic(
                0,
                &[
                    b"board.tool.plan",
                    run.as_uuid().as_bytes(),
                    call.as_bytes(),
                ],
            );
            let serialized = serde_json::to_string(&tasks).map_err(json_error)?;
            let fingerprint = format!("board.tool.plan:{group}:{acting}:{serialized}");
            if let Some(record) = store.command(command).await.map_err(store_error)? {
                if record.fingerprint != fingerprint {
                    return Err(ApiError::idempotency_conflict(format!(
                        "command {command} was reused with different parameters"
                    )));
                }
                drop(gate);
                let queued = schedule_container(
                    store,
                    state,
                    groups,
                    runs,
                    group,
                    plane.standing.limits.max_concurrent_runs_per_bot,
                )
                .await?;
                return Ok((record.result.unwrap_or_else(|| json!({})), queued));
            }
            (command, fingerprint)
        }
    };

    if matches!(mode, BotTaskWriteMode::Plan { .. }) {
        if tasks.is_empty() {
            return Err(ApiError::invalid_argument(
                "task_plan requires at least 1 Task",
            ));
        }
        if tasks.len() > neha_loop::tools::MAX_TASK_PLAN_TASKS {
            return Err(ApiError::invalid_argument(format!(
                "task_plan accepts at most {} Tasks",
                neha_loop::tools::MAX_TASK_PLAN_TASKS
            )));
        }
    }

    let mut assigned_ids: Vec<(Id, Id)> = Vec::with_capacity(tasks.len());
    let mut key_to_id: HashMap<&str, Id> = HashMap::new();
    for (index, item) in tasks.iter().enumerate() {
        let task_id = Id::new();
        let message_id = Id::new();
        assigned_ids.push((task_id, message_id));
        if item.text.trim().is_empty() {
            return Err(plan_item_error(
                &mode,
                index,
                item.key.as_deref(),
                "text",
                "text must not be empty",
            ));
        }
        if let Some(raw_key) = item.key.as_deref() {
            let key = raw_key.trim();
            if key.is_empty() {
                return Err(plan_item_error(
                    &mode,
                    index,
                    Some(raw_key),
                    "key",
                    "key must not be empty",
                ));
            }
            if key_to_id.insert(key, task_id).is_some() {
                return Err(plan_item_error(
                    &mode,
                    index,
                    Some(key),
                    "key",
                    format!("duplicate key {key:?}"),
                ));
            }
        }
    }

    let mut external_need_ids: Vec<Id> = Vec::new();
    for (index, item) in tasks.iter().enumerate() {
        for raw_need in &item.needs {
            let need = raw_need.trim();
            if key_to_id.contains_key(need) {
                continue;
            }
            let id = need.parse::<Id>().map_err(|_| {
                plan_item_error(
                    &mode,
                    index,
                    item.key.as_deref(),
                    "needs",
                    format!("{raw_need:?} is not a key in this plan or a Task in the Group"),
                )
            })?;
            external_need_ids.push(id);
        }
    }
    external_need_ids.sort_unstable();
    external_need_ids.dedup();
    let existing_need_views = store
        .reader()
        .tasks_by_ids(&external_need_ids)
        .await
        .map_err(store_error)?;

    let (run_message, run_chat, external_taint) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .runs
            .get(&run)
            .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
        (
            view.message,
            view.chat,
            neha_record::state::taint::run_external_tainted_hot(&state, run),
        )
    };
    let origin_message = match store
        .reader()
        .message_by_id(run_message)
        .await
        .map_err(store_error)?
    {
        Some(message) if message.chat == run_chat && message.author == Author::User(acting) => {
            Some(run_message)
        }
        _ => None,
    };

    struct PreparedTask {
        key: Option<String>,
        task: Id,
        message: Id,
        text: String,
        tags: Vec<String>,
        needs: Vec<Id>,
        assignee: Option<Id>,
        initial: TaskState,
    }

    let prepared = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        // A Bot-created Task stays in its Run's threaded container.
        if !state.is_threaded_container(group) || state.container_archived(group) {
            return Err(ApiError::not_found("no such Group"));
        }
        if !state
            .container_role(group, acting)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden("the User cannot post in the Group"));
        }

        let mut prepared = Vec::with_capacity(tasks.len());
        for (index, item) in tasks.iter().enumerate() {
            let (task_id, message_id) = assigned_ids[index];
            validate_task_assignee_reason(&state, group, acting, item.assignee, TaskWriter::Bot)
                .map_err(|reason| {
                    plan_item_error(&mode, index, item.key.as_deref(), "assignee", reason)
                })?;

            let mut resolved_needs = Vec::with_capacity(item.needs.len());
            let mut seen_needs = HashSet::with_capacity(item.needs.len());
            for need in &item.needs {
                let need = need.trim();
                let need_id = if let Some(&planned_id) = key_to_id.get(need) {
                    if planned_id == task_id {
                        return Err(plan_item_error(
                            &mode,
                            index,
                            item.key.as_deref(),
                            "needs",
                            "a Task cannot need itself",
                        ));
                    }
                    planned_id
                } else {
                    let existing_id = need.parse::<Id>().expect("validated above");
                    let view = existing_need_views
                        .get(&existing_id)
                        .filter(|task| task.group == group)
                        .ok_or_else(|| {
                            plan_item_error(
                                &mode,
                                index,
                                item.key.as_deref(),
                                "needs",
                                "a need is a Task in the Group",
                            )
                        })?;
                    if view.state == TaskState::Canceled {
                        return Err(plan_item_error(
                            &mode,
                            index,
                            item.key.as_deref(),
                            "needs",
                            "a canceled Task cannot be a need",
                        ));
                    }
                    existing_id
                };
                if seen_needs.insert(need_id) {
                    resolved_needs.push(need_id);
                }
            }

            // A plan-internal dependency is brand new and therefore not yet
            // Completed; only existing Completed Tasks satisfy a need at
            // creation time.
            let initial = if resolved_needs.iter().all(|need| {
                existing_need_views
                    .get(need)
                    .is_some_and(|task| task.state == TaskState::Completed)
            }) {
                TaskState::Ready
            } else {
                TaskState::Waiting
            };

            prepared.push(PreparedTask {
                key: item.key.as_deref().map(|key| key.trim().to_owned()),
                task: task_id,
                message: message_id,
                text: item.text.clone(),
                tags: item.tags.clone(),
                needs: resolved_needs,
                assignee: item.assignee,
                initial,
            });
        }
        prepared
    };

    if matches!(mode, BotTaskWriteMode::Plan { .. }) {
        // Existing Tasks cannot depend on newly-created Tasks, so any cycle
        // sits strictly within the planned graph.
        let planned_map: HashMap<Id, TaskView> = prepared
            .iter()
            .map(|item| {
                (
                    item.task,
                    TaskView {
                        task: item.task,
                        group,
                        root_message: item.message,
                        origin_message,
                        external_taint: external_taint.then_some(true),
                        thread: item.message,
                        owner: acting,
                        assignee: item.assignee,
                        tags: Vec::new(),
                        needs: item.needs.clone(),
                        state: item.initial,
                        active_run: None,
                        claimed_by: None,
                        created: neha::time::Timestamp::UNIX_EPOCH,
                        changed_seq: neha::seq::Seq::ZERO,
                    },
                )
            })
            .collect();
        for (index, item) in prepared.iter().enumerate() {
            if neha_record::state::board::forms_cycle_in_map(&planned_map, item.task, &item.needs) {
                return Err(plan_item_error(
                    &mode,
                    index,
                    item.key.as_deref(),
                    "needs",
                    "a Task's dependencies cannot form a cycle",
                ));
            }
        }
    }

    let mut drafts = Vec::with_capacity(prepared.len() * 2);
    let mut plan_results = Vec::with_capacity(prepared.len());
    for item in &prepared {
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": item.message,
                    "chat": group,
                    "text": item.text,
                    "mentions": [],
                    "all_bots": false,
                }),
            )
            .acting(acting),
        );
        drafts.push(
            EventDraft::new(
                EventKind::TaskCreated,
                Author::Bot(bot),
                serde_json::to_value(TaskCreated {
                    task: item.task,
                    group,
                    root_message: item.message,
                    owner: acting,
                    assignee: item.assignee,
                    tags: item.tags.clone(),
                    needs: item.needs.clone(),
                    state: item.initial,
                    source_group: None,
                    source_message: None,
                    origin_message,
                    external_taint: external_taint.then_some(true),
                })
                .map_err(json_error)?,
            )
            .acting(acting),
        );
        let mut entry = json!({
            "task": item.task,
            "message": item.message,
            "state": item.initial,
        });
        if let Some(key) = &item.key {
            entry["key"] = json!(key);
        }
        plan_results.push(entry);
    }

    let result = match mode {
        BotTaskWriteMode::Single => {
            let item = &prepared[0];
            json!({"task": item.task, "message": item.message})
        }
        BotTaskWriteMode::Plan { .. } => json!({"tasks": plan_results}),
    };

    let appended = append(
        store,
        command,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        let stored = store
            .command(command)
            .await
            .map_err(store_error)?
            .and_then(|record| record.result)
            .unwrap_or(result);
        drop(gate);
        let queued = schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.standing.limits.max_concurrent_runs_per_bot,
        )
        .await?;
        return Ok((stored, queued));
    }
    drop(gate);
    let queued = schedule_container(
        store,
        state,
        groups,
        runs,
        group,
        plane.standing.limits.max_concurrent_runs_per_bot,
    )
    .await?;
    Ok((result, queued))
}

/// Creates a Task from inside a Bot Run.
pub(crate) async fn create_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    text: String,
    tags: Vec<String>,
    needs: Vec<Id>,
    assignee: Option<Id>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    write_bot_tasks(
        write,
        run,
        group,
        BotTaskWriteMode::Single,
        vec![neha_loop::tools::PlannedTask {
            key: None,
            text,
            tags,
            needs: needs.into_iter().map(|id| id.to_string()).collect(),
            assignee,
        }],
    )
    .await
}

/// Creates a Bot's plan of dependent Tasks in one write.
pub(crate) async fn plan_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    call: &str,
    tasks: Vec<neha_loop::tools::PlannedTask>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    write_bot_tasks(write, run, group, BotTaskWriteMode::Plan { call }, tasks).await
}

/// Returns the Tasks a Group Bot may read.
pub(crate) async fn list_from_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    acting: Id,
) -> Result<serde_json::Value, ApiError> {
    Ok(json!(tasks_for_group(store, state, group, acting).await?))
}

/// Settles the Task one Bot Run owns.
///
/// A released Task is Ready again while the releasing Run keeps working, so
/// the container is scheduled once the write lands: an idle claimant takes it
/// at once. Returns the result and the Bots whose pumps the pass queued.
pub(crate) async fn settle_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    task_id: Id,
    target: TaskState,
    reason: Option<String>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    let gate = runs.gate(bot).await;
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let live = state
            .runs
            .get(&run)
            .is_some_and(|run| run.status.is_active());
        if !live {
            return Err(ApiError::conflict("the Run already ended"));
        }
    }
    let view = load_task(store, task_id).await?;
    if view.active_run != Some(run) || view.claimed_by != Some(bot) {
        return Err(ApiError::forbidden("this Run does not own the Task"));
    }
    if view.owner != acting {
        return Err(ApiError::forbidden("the Task belongs to another User"));
    }
    let owner = view.owner;
    let context = plane.context(Id::new());
    let result = json!({"task": task_id, "state": target});
    let command = Id::new();
    // The Run settles its Task explicitly, so the child lanes it spawned must
    // end in the same transaction: a released or failed Task leaves none
    // working that could deliver into it.
    let mut drafts = vec![
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            serde_json::to_value(TaskStateChanged {
                task: task_id,
                state: target,
                run: None,
                bot: None,
                by: owner,
                reason,
            })
            .map_err(json_error)?,
        )
        .acting(acting),
    ];
    {
        let view = load_task(store, task_id).await?;
        // The Run gives up a claim whose participants all end with it: the
        // record has to name them, or the Task keeps its claim until a retry
        // can.
        let chain = resolve_claim(store, state, &view).await?;
        // The Run that released or failed the Task keeps its own turn: it
        // loses the binding but is not one of the lanes the settlement ends.
        let caller = std::collections::HashSet::from([run]);
        let cascade_ids: Vec<Id> = {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            chain
                .ending_runs(&state)
                .into_iter()
                .filter(|id| !caller.contains(id))
                .collect()
        };
        let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
            &store.reader(),
            state,
            &cascade_ids,
        )
        .await
        .map_err(store_error)?;
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        drafts.extend(claim_cascade_drafts_except(
            &state,
            &chain,
            &caller,
            &pending_approvals,
        ));
    }
    let appended = append(
        store,
        command,
        format!("board.tool.settle:{command}"),
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if !appended.existing {
        super::runs::release_ended_executions(&context, &appended.events);
    }
    drop(gate);
    let queued = if target == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            view.group,
            plane.standing.limits.max_concurrent_runs_per_bot,
        )
        .await?
    } else {
        Vec::new()
    };
    Ok((result, queued))
}

/// Returns where the Run that spawned one Child came from.
///
/// The parent may have ended and left Hot state, so the query reads the
/// projection row when Hot no longer holds it.
async fn child_parent(
    plane: &crate::commands::plane::CommandPlane,
    child: &neha_record::state::RunView,
) -> Result<Option<neha_record::state::RunView>, ApiError> {
    let Some(parent) = child.subagent_parent else {
        return Ok(None);
    };
    let hot = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .runs
        .get(&parent)
        .cloned();
    if hot.is_some() {
        return Ok(hot);
    }
    plane
        .store
        .reader()
        .run_by_id(parent)
        .await
        .map_err(store_error)
}

/// Decides what one finished Subagent of a Board Task implies.
///
/// The caller holds the Bot's gate, so the claim, the binding, and the budget
/// cannot move between this decision and the write it implies. The method takes
/// no lock the caller holds and schedules nothing: the caller releases the gate
/// before it wakes a pump.
pub(crate) async fn delivery_decision_locked(
    plane: &crate::commands::plane::CommandPlane,
    bot: Id,
    child: &neha_record::state::RunView,
) -> Result<DeliveryDecision, ApiError> {
    let thread = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if neha_record::state::StateAccess::container_kind(&*state, child.chat).is_none()
            || state.container_archived(child.chat)
        {
            return Ok(DeliveryDecision::Wait);
        }
        state.run_thread(child)
    };
    let task = plane
        .store
        .reader()
        .task_for_thread(child.chat, thread)
        .await
        .map_err(store_error)?;
    let Some(task) = task else {
        return Ok(DeliveryDecision::Ordinary {
            excluded_runs: Vec::new(),
        });
    };
    // A Task that no longer owns a claim leaves its old results alone, but the
    // Thread is ordinary again: a Child an ordinary Run spawned reads like any
    // Chat or Group result, while a Child of the ended claim neither wakes nor
    // becomes a new delivery.
    if !crate::board::is_bound(task.state) {
        let parent = child_parent(plane, child).await?;
        let parent_is_claim = parent
            .as_ref()
            .map(neha_record::state::task_chain::is_claim_run);
        let excluded_runs = if parent_is_claim == Some(false) {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let chain = state.task_chain(&task);
            excluded_claim_runs(&state, bot, child, &chain)
        } else {
            Vec::new()
        };
        return Ok(delivery_for_orphan(parent_is_claim, excluded_runs));
    }
    let chain = neha_record::state::task_chain::resolve(&plane.store.reader(), &plane.state, &task)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // A delivery continues a claim the record can walk to its start: on a
    // partial one the reactor would refuse the binding it implies.
    if !chain.is_complete() {
        return Ok(DeliveryDecision::Wait);
    }
    let Some(binding) = chain.bound() else {
        return Ok(DeliveryDecision::Wait);
    };
    // Only a Subagent this claim spawned may continue it. The child may have
    // left Hot state already, so its own recorded parent decides: a child of
    // an earlier claim, or of an ordinary Run of the same Thread, is stale.
    let in_claim = child
        .subagent_parent
        .is_some_and(|parent| chain.is_claim(parent))
        || chain.is_child(child.id);
    if !in_claim {
        // An ordinary child is ordinary Group work even while a Task lives
        // beside it: it follows its own scope, not the Task's acting User, and
        // its own delivery wakes it without touching the Task's binding.
        let parent = child_parent(plane, child).await?;
        let parent_is_claim = parent
            .as_ref()
            .map(neha_record::state::task_chain::is_claim_run);
        let excluded_runs = if parent_is_claim == Some(false) {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            excluded_claim_runs(&state, bot, child, &chain)
        } else {
            Vec::new()
        };
        return Ok(delivery_for_orphan(parent_is_claim, excluded_runs));
    }
    // The claim's own child must work this Task: its Thread and the User the
    // claim acts for.
    let in_scope = child.chat == task.group
        && child.thread_id.unwrap_or(child.message) == task.thread
        && chain.acting().is_none_or(|acting| child.acting == acting);
    if !in_scope {
        return Ok(DeliveryDecision::Wait);
    }
    // R-b: a delivery is queued only when the binding Run is terminal. A
    // working or waiting binding reads its own results at its next step.
    let bound = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&binding).map(|run| run.status)
    };
    let bound = match bound {
        Some(status) => Some(status),
        None => plane
            .store
            .reader()
            .run_by_id(binding)
            .await
            .map_err(store_error)?
            .map(|run| run.status),
    };
    // Only a successful binding hands the claim to a delivery. A failed or
    // stopped one ends the Task through the reactor instead.
    if bound != Some(neha::record::RunStatus::Succeeded) {
        return Ok(DeliveryDecision::Wait);
    }
    let mut snapshot = crate::board::snapshot(
        plane.store.as_ref(),
        &plane.state,
        &task,
        &crate::board::Batch::default(),
        &std::collections::HashMap::new(),
    )
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?;
    // A participant that waits for a person keeps the claim parked; no
    // delivery Run may start over that wait.
    if snapshot.waiting || snapshot.undelivered == 0 {
        return Ok(DeliveryDecision::Wait);
    }
    let limit = plane.standing.limits.max_subagent_deliveries;
    let spent = {
        let thread = {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.run_thread_id(child)
        };
        let context = plane
            .store
            .reader()
            .delivery_context(neha_record_sql::store::read::DeliveryContextQuery {
                bot,
                chat: child.chat,
                acting: child.acting,
                thread,
                since: chain.claim_start(),
                include_budget: true,
                claim_deliveries_only: true,
            })
            .await
            .map_err(store_error)?;
        context.deliveries_since_user >= u64::from(limit)
    };
    if spent {
        snapshot.budget_exhausted = Some(limit);
        let steps = crate::board::continuation_steps(&snapshot);
        let mut drafts = crate::board::continuation_drafts(&task, &steps)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if drafts.is_empty() {
            return Ok(DeliveryDecision::Wait);
        }
        if steps.iter().any(|step| {
            matches!(
                step,
                crate::board::Step::Settle {
                    state: TaskState::Failed,
                    ..
                }
            )
        }) {
            let ending_ids: Vec<Id> = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                snapshot.chain.ending_runs(&state)
            };
            let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
                &plane.store.reader(),
                &plane.state,
                &ending_ids,
            )
            .await
            .map_err(store_error)?;
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            drafts.extend(claim_cascade_drafts(
                &state,
                &snapshot.chain,
                &pending_approvals,
            ));
        }
        let appended = plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                format!("board.task.budget:{}", child.id),
                drafts,
            ))
            .await
            .map_err(store_error)?;
        if !appended.existing {
            super::runs::release_ended_runs(&plane.runs, &appended.events);
        }
        return Ok(DeliveryDecision::Settled { chat: task.group });
    }
    Ok(DeliveryDecision::Continue { parent: binding })
}

/// Decides whether an ending main Run bound to a Board Task still has an
/// active claim child or an undelivered claim child result.
///
/// The caller holds the Bot's `gate`, so this takes no `admit` or `gate` lock.
pub(crate) async fn has_pending_claim_work_locked(
    plane: &crate::commands::plane::CommandPlane,
    run: Id,
) -> Result<bool, ApiError> {
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(view) = state.runs.get(&run) else {
            return Ok(false);
        };
        if view.subagent.is_some() {
            return Ok(false);
        }
    }
    let Some(task) = plane
        .store
        .reader()
        .task_for_active_run(run)
        .await
        .map_err(store_error)?
    else {
        return Ok(false);
    };
    let chain = neha_record::state::task_chain::resolve(&plane.store.reader(), &plane.state, &task)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if chain.children.iter().any(|child| {
            state
                .runs
                .get(child)
                .is_some_and(|child| child.status.is_active())
        }) {
            return Ok(true);
        }
    }
    let (Some(bot), Some(acting)) = (task.claimed_by, chain.acting()) else {
        return Ok(false);
    };
    let pending = plane
        .store
        .reader()
        .pending_deliveries(neha_record::store::read::PendingDeliveryQuery {
            bot,
            chat: Some(task.group),
            acting: Some(acting),
            cancelled: false,
        })
        .await
        .map_err(store_error)?;
    Ok(pending.iter().any(|child| {
        !child.delivered
            && child
                .subagent_parent
                .is_some_and(|parent| chain.is_claim(parent))
    }))
}

/// Verifies where a Run's authorizing User request Message lives.
///
/// - For `BoardTask`: fails closed with
///   [`neha_bot::ports::RunOriginMessage::Unverifiable`] whenever the bound
///   Task is missing or its group/root no longer matches
///   `(check.chat, check.anchor_message)`.
/// - For `ProcessEvent`: checks the Run's active Task (falling back to
///   `check.parent_run`) and inherits its verified origin when the Task is
///   bound in `(check.chat, check.thread)`; otherwise returns
///   [`neha_bot::ports::RunOriginMessage::Direct`] with `check.anchor_message`
///   so unbound wakes (such as 1:1 Chat wakes) fall through to the ordinary
///   Message author check.
pub(crate) async fn verify_run_origin_message(
    plane: &crate::commands::plane::CommandPlane,
    check: neha_bot::ports::RunOriginCheck,
) -> Result<neha_bot::ports::RunOriginMessage, ApiError> {
    let reader = plane.store.reader();
    match check.origin {
        neha::record::RunOrigin::BoardTask => {
            let Some(task) = reader
                .task_for_active_run(check.run)
                .await
                .map_err(store_error)?
            else {
                return Ok(neha_bot::ports::RunOriginMessage::Unverifiable);
            };
            // The Run must still be anchored at this Task's own root Message; a
            // stale or moved binding never authorizes the Task's text.
            if task.group != check.chat || task.root_message != check.anchor_message {
                return Ok(neha_bot::ports::RunOriginMessage::Unverifiable);
            }
            let origin_message = reader
                .task_created_origin(task.task)
                .await
                .map_err(store_error)?
                .and_then(|origin| origin.origin_message);
            Ok(match origin_message {
                Some(origin_id) => neha_bot::ports::RunOriginMessage::Override(origin_id),
                None => neha_bot::ports::RunOriginMessage::Direct(task.root_message),
            })
        }
        neha::record::RunOrigin::ProcessEvent => {
            let task = match reader
                .task_for_active_run(check.run)
                .await
                .map_err(store_error)?
            {
                Some(task) => Some(task),
                None => match check.parent_run {
                    Some(parent) => reader
                        .task_for_active_run(parent)
                        .await
                        .map_err(store_error)?,
                    None => None,
                },
            };
            match task {
                Some(task)
                    if neha_record::state::task_chain::is_bound(task.state)
                        && task.group == check.chat
                        && task.thread == check.thread =>
                {
                    let origin_message = reader
                        .task_created_origin(task.task)
                        .await
                        .map_err(store_error)?
                        .and_then(|origin| origin.origin_message);
                    Ok(match origin_message {
                        Some(origin_id) => neha_bot::ports::RunOriginMessage::Override(origin_id),
                        None => neha_bot::ports::RunOriginMessage::Direct(task.root_message),
                    })
                }
                _ => Ok(neha_bot::ports::RunOriginMessage::Direct(
                    check.anchor_message,
                )),
            }
        }
        _ => Ok(neha_bot::ports::RunOriginMessage::Direct(
            check.anchor_message,
        )),
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;

    use super::{DeliveryDecision, delivery_for_orphan};

    #[test]
    fn a_result_whose_parent_the_record_lost_never_reads_as_ordinary() {
        let excluded = vec![Id::new()];
        // A child whose parent row is gone may belong to a cancelled claim, so
        // the ended Task neither wakes nor queues it.
        assert!(matches!(
            delivery_for_orphan(None, excluded.clone()),
            DeliveryDecision::Wait
        ));
        assert!(
            matches!(
                delivery_for_orphan(Some(true), excluded.clone()),
                DeliveryDecision::Wait
            ),
            "a child of the claim stays unread"
        );
        assert_eq!(
            delivery_for_orphan(Some(false), excluded.clone()),
            DeliveryDecision::Ordinary {
                excluded_runs: excluded
            },
            "a child of an ordinary Run wakes like any result while keeping excluded claim runs"
        );
    }
}
