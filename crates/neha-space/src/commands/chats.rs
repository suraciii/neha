//! The Chat, Group, Message, and File commands.
//!
//! A write handler validates the caller and records the Conversation's
//! events; a read handler projects what that caller may see. The Message send
//! lives in `crate::dispatch::send`, its routing and access rules in
//! `neha_record::conversation`, and shared record/replay helpers in the parent
//! module.

use std::collections::HashSet;

use axum::http::StatusCode;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, FileAdded, GroupBotSubscription, GroupBotSubscriptionSet,
    GroupCanvasSaved, GroupGrantRevoked, GroupGrantSet, GroupMemberRef, GroupPrincipal, GroupRole,
    GroupUpdated, MAX_GROUP_CANVAS_BYTES, PlanUpdated,
};
use neha::seq::Seq;
use neha::surface::{FileSummary, GroupCreate, GroupUpdate};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_blob::blobs::BlobsError;
use neha_record::conversation::access::require_group_bot_access;
use neha_record::conversation::drafts::file_added;
use neha_record::state::{
    ChatListEntry, ChatStatus, ChatView, ConversationView, State, StateAccess,
};
use neha_record_sql::store::ProjectedStore;
use neha_space_api::responses::{
    ChatOpenResult, GroupArchiveResult, GroupBotSubscribeResult, GroupCreateResult,
    GroupDeleteResult, GroupGrantRevokeResult, GroupGrantSetResult, GroupLeaveResult,
    GroupMemberResult, GroupUpdateResult, WorkPlanClearResult,
};

use super::{
    ChatsEnv, FileReservation, FileUpload, Outcome, append, append_request,
    can_use_bot_or_not_found, fill_run_summaries, json_error, read, read_json, recorded_outcome,
    replay_owned, stop_end_events, store_error,
};

/// Reads the compact work plan summaries of the named Threads in one query.
async fn work_plan_summaries_for_threads(
    store: &ProjectedStore,
    thread_ids: &[Id],
) -> Result<std::collections::HashMap<Id, neha_record::state::WorkPlanSummary>, ApiError> {
    let mut thread_ids: Vec<Id> = thread_ids.to_vec();
    thread_ids.sort_unstable();
    thread_ids.dedup();
    if thread_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let snapshots = store
        .reader()
        .threads_by_ids(&thread_ids)
        .await
        .map_err(store_error)?;
    Ok(snapshots
        .into_iter()
        .filter_map(|snapshot| {
            snapshot
                .thread
                .work_plan_summary
                .map(|summary| (snapshot.thread.id, summary))
        })
        .collect())
}

/// Fills every active Run summary of the listed Groups from one batched Thread
/// read. A Run anchored at a Thread root carries no `thread_id`, so its work
/// surface is the Run's anchor Message (`State::run_thread`).
async fn decorate_group_work_plans(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &mut [neha_record::state::GroupView],
) -> Result<(), ApiError> {
    let thread_for: std::collections::HashMap<Id, Id> = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        groups
            .iter()
            .flat_map(|group| group.active_runs.iter())
            .filter_map(|run| {
                let thread = run
                    .thread_id
                    .or_else(|| state.runs.get(&run.run).map(|view| state.run_thread(view)));
                thread.map(|thread| (run.run, thread))
            })
            .collect()
    };
    let thread_ids: Vec<Id> = thread_for.values().copied().collect();
    let summaries = work_plan_summaries_for_threads(store, &thread_ids).await?;
    for group in groups {
        for run in &mut group.active_runs {
            if let Some(thread) = thread_for.get(&run.run)
                && let Some(summary) = summaries.get(thread)
            {
                run.work_plan_summary = Some(summary.clone());
                run.plan = summary.progress();
            }
        }
    }
    Ok(())
}

/// Creates a Group and its initial membership in one transaction.
pub(crate) async fn group_create(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: GroupCreate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    if arguments.name.is_empty()
        || arguments.name.len() > 80
        || arguments.name.chars().any(char::is_control)
    {
        return Err(ApiError::invalid_argument("a Group needs a bounded name"));
    }
    let mut users = arguments.users;
    users.retain(|user| *user != account.id);
    users.sort_unstable();
    users.dedup();
    let mut bots = arguments.bots;
    bots.sort_unstable();
    bots.dedup();
    if bots.len() > 10 {
        return Err(ApiError::invalid_argument("a Group holds at most ten Bots"));
    }
    let shared = arguments.public || !users.is_empty();
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        for user in std::iter::once(&account.id).chain(users.iter()) {
            if !state.users.contains_key(user) {
                return Err(ApiError::invalid_argument(format!("no such User: {user}")));
            }
        }
        for bot in &bots {
            require_group_bot_access(&state, *bot, account.id, shared)?;
        }
    }
    let description = super::check_description(arguments.description, false)?;
    let group = Id::new();
    let mut group_created = json!({"group": group, "owner": account.id, "name": arguments.name});
    if let Some(description) = &description {
        group_created["description"] = json!(description);
    }
    let mut drafts = vec![EventDraft::new(
        EventKind::GroupCreated,
        Author::User(account.id),
        group_created,
    )];
    for user in users {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(account.id),
            serde_json::to_value(GroupGrantSet {
                group,
                principal: GroupPrincipal::User { id: user },
                role: GroupRole::Post,
            })
            .map_err(json_error)?,
        ));
    }
    for bot in bots {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(account.id),
            serde_json::to_value(GroupGrantSet {
                group,
                principal: GroupPrincipal::Bot { id: bot },
                role: GroupRole::Post,
            })
            .map_err(json_error)?,
        ));
    }
    if arguments.public {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(account.id),
            serde_json::to_value(GroupGrantSet {
                group,
                principal: GroupPrincipal::Everyone,
                role: GroupRole::Read,
            })
            .map_err(json_error)?,
        ));
    }
    let result = serde_json::to_value(GroupCreateResult {
        group,
        created: true,
        user: account.id,
        public: arguments.public,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes a Group's name or discovery description.
pub(crate) async fn group_update(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: GroupUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    if update.name.is_none() && update.description.is_none() && !update.clear_description {
        return Err(ApiError::invalid_argument(
            "a Group update changes its name or description",
        ));
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[update.group]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let description = super::check_description(update.description, update.clear_description)?;
    let name = update.name.map(|name| name.trim().to_owned());
    if name.as_deref().is_some_and(str::is_empty) {
        return Err(ApiError::invalid_argument("a Group needs a name"));
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .groups
            .get(&update.group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let held = state
            .group_role(update.group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if !held.includes(GroupRole::Manage) {
            return Err(ApiError::forbidden("only a Group manager changes it"));
        }
        if view.archived {
            return Err(ApiError::conflict("the Group is archived"));
        }
    }
    let event = GroupUpdated {
        group: update.group,
        name,
        description,
        clear_description: update.clear_description,
    };
    event.validate().map_err(|error| match error {
        neha::record::EventDataError::Data(message) => ApiError::invalid_argument(message),
        other => ApiError::invalid_argument(other.to_string()),
    })?;
    let result = serde_json::to_value(GroupUpdateResult {
        group: update.group,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::GroupUpdated,
            Author::User(account.id),
            serde_json::to_value(&event).map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Adds one User or Bot to a Group.
pub(crate) async fn group_member_add(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    member: GroupMemberRef,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let was_shared = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .groups
            .get(&group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let Some(held) = state.group_role(group, account.id) else {
            return Err(ApiError::not_found("no such Group"));
        };
        if !held.includes(GroupRole::Manage) {
            return Err(ApiError::forbidden("only a Group manager adds a member"));
        }
        if view.archived {
            return Err(ApiError::conflict("the Group is archived"));
        }
        if view.members.iter().any(|added| added.member == member) {
            return Err(ApiError::invalid_argument(
                "the member already belongs to the Group",
            ));
        }
        match member {
            GroupMemberRef::User { id } => {
                if view.owner == id {
                    return Err(ApiError::invalid_argument(
                        "the Group Owner already belongs to the Group",
                    ));
                }
                if !state.users.contains_key(&id) {
                    return Err(ApiError::invalid_argument(format!("no such User: {id}")));
                }
            }
            GroupMemberRef::Bot { id } => {
                require_group_bot_access(&state, id, account.id, state.is_shared_container(group))?;
                if view
                    .members
                    .iter()
                    .filter(|added| matches!(added.member, GroupMemberRef::Bot { .. }))
                    .count()
                    >= 10
                {
                    return Err(ApiError::invalid_argument("a Group holds at most ten Bots"));
                }
            }
        }
        state.is_shared_container(group)
    };
    let principal = match member {
        GroupMemberRef::User { id } => GroupPrincipal::User { id },
        GroupMemberRef::Bot { id } => GroupPrincipal::Bot { id },
    };
    let draft = EventDraft::new(
        EventKind::GroupGrantSet,
        Author::User(account.id),
        serde_json::to_value(GroupGrantSet {
            group,
            principal,
            role: GroupRole::Post,
        })
        .map_err(json_error)?,
    );
    let result = serde_json::to_value(GroupMemberResult {
        group,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    // A group that just gained another human stops the background processes
    // its Bots kept on Granted Computers; Home Computer processes keep running.
    if !was_shared && {
        context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .is_shared_container(group)
    } {
        crate::commands::cleanup::stop_granted_computer_background_processes(
            context.core,
            &context.cleanup,
            group,
        )
        .await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one Group member and ends the work that member held in the Group.
pub(crate) async fn group_member_remove(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    member: GroupMemberRef,
) -> Result<Outcome, ApiError> {
    remove_group_member(
        context,
        account,
        command_id,
        fingerprint,
        group,
        member,
        false,
    )
    .await
}

/// Leaves a Group and ends only the caller's work there.
pub(crate) async fn group_leave(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
) -> Result<Outcome, ApiError> {
    remove_group_member(
        context,
        account,
        command_id,
        fingerprint,
        group,
        GroupMemberRef::User { id: account.id },
        true,
    )
    .await
}

/// The Users whose effective Group role falls below Post after a change.
enum StopGroup {
    /// One explicit User Grant.
    User(Id),
    /// The Everyone Grant; explicit Post holders keep their work.
    Everyone {
        owner: Id,
        explicit_post: HashSet<Id>,
    },
}

impl StopGroup {
    async fn stop_processes(self, context: &ChatsEnv<'_>, group: Id) {
        let cleanup = &context.cleanup;
        match self {
            Self::User(id) => cleanup.chat_acting(group, id).await,
            Self::Everyone {
                owner,
                mut explicit_post,
            } => {
                explicit_post.insert(owner);
                cleanup.chat_except(group, &explicit_post).await;
            }
        }
    }
}

/// Ends every active Run in a Group that matches, under the Bots' gates.
///
/// The returned guards stay alive until the caller records the grant change,
/// so no Run can be admitted between the stop and the change.
async fn end_group_runs(
    context: &ChatsEnv<'_>,
    group: Id,
    select: impl Fn(&neha_record::state::RunView) -> bool,
) -> Result<(Vec<EventDraft>, Vec<crate::commands::OwnedLockGuard<()>>), ApiError> {
    let bots = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .groups
            .get(&group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let mut bots = view
            .members
            .iter()
            .filter_map(|member| match member.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            })
            .collect::<Vec<_>>();
        bots.sort_unstable();
        bots.dedup();
        bots
    };
    let mut guards = Vec::new();
    for bot in &bots {
        guards.push(context.core.runs.admit(*bot).await);
    }
    for bot in &bots {
        guards.push(context.core.runs.gate(*bot).await);
    }
    let runs = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .chat_all_active_runs(group)
            .into_iter()
            .filter(|run| select(run))
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut drafts = Vec::new();
    for run in runs {
        drafts.extend(stop_end_events(context.core, &run).await?);
    }
    Ok((drafts, guards))
}

async fn remove_group_member(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    member: GroupMemberRef,
    self_leave: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[group]).await;
    let (bots, keep_post) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .groups
            .get(&group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let removed = view
            .members
            .iter()
            .find(|added| added.member == member)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Group member"))?;
        let manager = state
            .group_role(group, account.id)
            .is_some_and(|role| role.includes(GroupRole::Manage));
        match member {
            GroupMemberRef::User { id } => {
                if view.owner == id {
                    return Err(ApiError::forbidden("the Group Owner cannot leave"));
                }
                if id == account.id && view.public() {
                    return Err(ApiError::forbidden(
                        "a public Group has no leave; mute it instead",
                    ));
                }
                if self_leave {
                    if id != account.id {
                        return Err(ApiError::forbidden("only the member may leave the Group"));
                    }
                    if view.public() {
                        return Err(ApiError::forbidden(
                            "a public Group has no leave; mute it instead",
                        ));
                    }
                } else if !manager {
                    if state.group_role(group, account.id).is_none() {
                        return Err(ApiError::not_found("no such Group"));
                    }
                    return Err(ApiError::forbidden("only a Group manager removes a User"));
                }
            }
            GroupMemberRef::Bot { id } => {
                let bot = state
                    .bots
                    .get(&id)
                    .ok_or_else(|| ApiError::not_found("no such Bot"))?;
                if !manager && removed.added_by != Some(account.id) && bot.owner != account.id {
                    if state.group_role(group, account.id).is_none() {
                        return Err(ApiError::not_found("no such Group"));
                    }
                    return Err(ApiError::forbidden("this User cannot remove the Group Bot"));
                }
            }
        }
        let mut bots = view
            .members
            .iter()
            .filter_map(|added| match added.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            })
            .collect::<Vec<_>>();
        if let GroupMemberRef::Bot { id } = member {
            bots.retain(|bot| *bot == id);
        }
        bots.sort_unstable();
        bots.dedup();
        let keep_post = match member {
            GroupMemberRef::User { id } => {
                view.owner == id
                    || view
                        .everyone
                        .is_some_and(|role| role.includes(GroupRole::Post))
            }
            GroupMemberRef::Bot { .. } => false,
        };
        (bots, keep_post)
    };
    let mut admits = Vec::new();
    for bot in &bots {
        admits.push(context.core.runs.admit(*bot).await);
    }
    let mut gates = Vec::new();
    for bot in &bots {
        gates.push(context.core.runs.gate(*bot).await);
    }
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let mut drafts = Vec::new();
    let runs = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .chat_all_active_runs(group)
            .into_iter()
            .filter(|run| match member {
                GroupMemberRef::User { id } => run.acting == id && !keep_post,
                GroupMemberRef::Bot { id } => run.bot == id,
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    for run in runs {
        drafts.extend(stop_end_events(context.core, &run).await?);
    }
    let principal = match member {
        GroupMemberRef::User { id } => GroupPrincipal::User { id },
        GroupMemberRef::Bot { id } => GroupPrincipal::Bot { id },
    };
    drafts.push(EventDraft::new(
        EventKind::GroupGrantRevoked,
        Author::User(account.id),
        serde_json::to_value(GroupGrantRevoked { group, principal }).map_err(json_error)?,
    ));
    let result = serde_json::to_value(GroupLeaveResult {
        group,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    super::cleanup::release_ended_executions(
        context.core.runs,
        context.computers.screens,
        &appended.events,
    );
    // Withdrawing a member's authority also ends the background processes it
    // started in this Group: they outlive their Run, so the Run cascade above
    // cannot reach them.
    {
        let cleanup = &context.cleanup;
        match member {
            // An Owner keeps Post implicitly, and an explicit member still
            // posts through a Group-wide Post Grant when their own grant is
            // removed: their background processes stay reachable.
            GroupMemberRef::User { id } if !keep_post => cleanup.chat_acting(group, id).await,
            GroupMemberRef::User { .. } => {}
            GroupMemberRef::Bot { id } => cleanup.chat_bot(group, id).await,
        }
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Archives or restores a Group.
///
/// Archiving stops active Runs, returns bound Tasks to Ready, cleans up
/// background processes, and clears deferred wakes using the same container
/// stop transaction as standalone Boards; restoring resumes Ready Tasks.
pub(crate) async fn group_archive(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    archived: bool,
) -> Result<Outcome, ApiError> {
    let _group = context.core.locks.groups().lock_many(&[group]).await;
    if let Some(mut outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        if !archived {
            drop(_group);
            outcome.queued = crate::commands::board::schedule_container(
                context.core.store,
                context.core.state,
                context.core.locks.groups(),
                context.core.runs,
                group,
                context.core.effective_max_concurrent_runs_per_bot(),
            )
            .await?;
        }
        return Ok(outcome);
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if !state
            .group_role(group, account.id)
            .is_some_and(|role| role.includes(GroupRole::Manage))
        {
            return Err(ApiError::forbidden(
                "only a Group manager changes its archive state",
            ));
        }
    }
    let draft = EventDraft::new(
        EventKind::GroupArchived,
        Author::User(account.id),
        serde_json::to_value(neha::record::GroupArchived { group, archived })
            .map_err(json_error)?,
    );
    let result =
        serde_json::to_value(GroupArchiveResult { group, archived }).map_err(json_error)?;
    if archived {
        let (mut outcome, freed_bots) = crate::commands::board::stop_container_and_append(
            super::CommandEnvelope {
                context: crate::commands::WorkspaceEnv {
                    core: context.core,
                    computers: context.computers,
                },
                account,
                command_id,
                fingerprint,
            },
            &context.cleanup,
            group,
            neha::record::TaskState::Ready,
            vec![draft],
            result,
        )
        .await?;
        drop(_group);
        outcome
            .queued
            .extend(crate::commands::board::schedule_freed_bots(context.core, &freed_bots).await);
        return Ok(outcome);
    }
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        drop(_group);
        let mut outcome = recorded_outcome(context.core.store, command_id).await?;
        outcome.queued = crate::commands::board::schedule_container(
            context.core.store,
            context.core.state,
            context.core.locks.groups(),
            context.core.runs,
            group,
            context.core.effective_max_concurrent_runs_per_bot(),
        )
        .await?;
        return Ok(outcome);
    }
    drop(_group);
    let queued = crate::commands::board::schedule_container(
        context.core.store,
        context.core.state,
        context.core.locks.groups(),
        context.core.runs,
        group,
        context.core.effective_max_concurrent_runs_per_bot(),
    )
    .await?;
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued,
        events: appended.events,
    })
}

/// Deletes a Group and ends every Run and waiting request in it.
pub(crate) async fn group_delete(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[group]).await;
    let (bots, members, public) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if view.owner != account.id {
            return Err(ApiError::forbidden("only the Group Owner deletes a Group"));
        }
        let mut bots = view
            .members
            .iter()
            .filter_map(|member| match member.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            })
            .collect::<Vec<_>>();
        bots.sort_unstable();
        bots.dedup();
        let mut members = view
            .members
            .iter()
            .filter_map(|member| match member.member {
                GroupMemberRef::User { id } => Some(id),
                GroupMemberRef::Bot { .. } => None,
            })
            .collect::<Vec<_>>();
        members.sort_unstable();
        (bots, members, view.public())
    };
    let mut admits = Vec::new();
    for bot in &bots {
        admits.push(context.core.runs.admit(*bot).await);
    }
    let mut gates = Vec::new();
    for bot in &bots {
        gates.push(context.core.runs.gate(*bot).await);
    }
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let runs = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .chat_all_active_runs(group)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut drafts = Vec::new();
    for run in runs {
        drafts.extend(stop_end_events(context.core, &run).await?);
    }
    drafts.push(EventDraft::new(
        EventKind::GroupDeleted,
        Author::User(account.id),
        json!({
            "group": group,
            "deleted_by": account.id,
            "members": members,
            "was_public": public,
        }),
    ));
    let result = serde_json::to_value(GroupDeleteResult {
        group,
        deleted: true,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    super::cleanup::release_ended_executions(
        context.core.runs,
        context.computers.screens,
        &appended.events,
    );
    // Every background process in the deleted Group dies with it, including
    // the ones whose Runs already ended.
    context.cleanup.chat(group).await;
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
        worker.clear_deferred_wakes_for_chat(group);
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Opens the caller's Chat with a Bot, creating it on first open.
///
/// Only a User the Bot allows may open one. A Chat the record already holds is
/// answered as it is, so the command is idempotent across retries.
pub(crate) async fn chat_open(
    context: &super::Core<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    // A retried command answers only while the Bot still lets the User use it:
    // taking access away takes the answer, including one the record already
    // holds.
    can_use_bot_or_not_found(context.state, bot, account.id)?;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if let Some(outcome) = open_chat_outcome(context, account, bot).await? {
        context
            .store
            .record_command_result(command_id, fingerprint, account.id, outcome.result.clone())
            .await
            .map_err(store_error)?;
        return Ok(outcome);
    }
    // The Bot's admit lock serializes two opens of the same Bot, so two
    // command ids cannot record two Chats for one User and Bot. A sharing
    // change takes the same lock, so the access checked here is the one the
    // replay and the create run under.
    let _admit = context.runs.admit(bot).await;
    can_use_bot_or_not_found(context.state, bot, account.id)?;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if let Some(outcome) = open_chat_outcome(context, account, bot).await? {
        context
            .store
            .record_command_result(command_id, fingerprint, account.id, outcome.result.clone())
            .await
            .map_err(store_error)?;
        return Ok(outcome);
    }
    let chat = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        Id::new()
    };
    let view = ChatView {
        id: chat,
        owner: account.id,
        bot,
        status: ChatStatus::Idle,
        active_run: None,
        plan: None,
        work_plan_summary: None,
        work_plan: None,
        waiting: None,
        background: None,
        last_message_preview: None,
    };
    let result = serde_json::to_value(ChatOpenResult {
        chat: view,
        work_plan: None,
        user: account.id,
        created: true,
    })
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::ChatCreated,
        Author::User(account.id),
        json!({"chat": chat, "owner": account.id, "bot": bot}),
    );
    let appended = append(
        context.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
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

/// Answers a `chat_open` with the Chat a User already has, without a record.
async fn open_chat_outcome(
    context: &super::Core<'_>,
    account: &Account,
    bot: Id,
) -> Result<Option<Outcome>, ApiError> {
    let chat = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // `chat_open` is an act: it answers only while the Bot still lets the
        // User use it. Retained history reads use `owned_chat` instead.
        state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        state.chat_with(bot, account.id).map(|chat| {
            let mut chat = chat.clone();
            chat.background = Some(state.background_for_chat(chat.id, Some(account.id)));
            chat
        })
    };
    let Some(chat) = chat else {
        return Ok(None);
    };
    let work_plan = chat.work_plan.clone();

    Ok(Some(Outcome::read(ChatOpenResult {
        chat,
        work_plan,
        user: account.id,
        created: false,
    })?))
}

/// A validated File whose bytes are already in the store.
#[derive(Debug)]
pub(crate) struct PreparedFile {
    pub(crate) name: String,
    pub(crate) media_type: String,
    pub(crate) sha256: String,
    pub(crate) size: u64,
    /// Held through `record_prepared_file`; Drop releases failed, cancelled,
    /// and successful writes alike.
    _reservation: FileReservation,
}

/// Checks and stores a File without holding any Conversation or Bot lock.
pub(crate) async fn prepare_file(
    context: &ChatsEnv<'_>,
    owner: Id,
    chat: Id,
    upload: FileUpload,
) -> Result<PreparedFile, ApiError> {
    let FileUpload {
        name,
        media_type,
        bytes,
    } = upload;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        require_file_post(&state, owner, chat)?;
    }
    // The name and type are refused before the bytes take any room.
    FileAdded::check_name(&name)
        .and_then(|()| FileAdded::check_media_type(&media_type))
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    // The bytes are written before the record that names them, so the record
    // never names bytes the Space does not hold.
    let size = bytes.len() as u64;
    let _reservation = context
        .files
        .quota
        .reserve(context.core.store.backend(), size)
        .await?;
    let sha256 = context.files.blobs.put(bytes).await?;

    Ok(PreparedFile {
        name,
        media_type,
        sha256,
        size,
        _reservation,
    })
}

/// Checks and stores a streamed File without holding any Conversation or Bot
/// lock.
///
/// The name and media type are refused before the stream is read, and the
/// upload stops at the File size limit with a `413` instead of buffering the
/// body. The bytes are written before the record that names them.
pub(crate) async fn prepare_file_stream<S>(
    context: &ChatsEnv<'_>,
    owner: Id,
    chat: Id,
    name: String,
    media_type: String,
    stream: S,
) -> Result<PreparedFile, ApiError>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send,
{
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        require_file_post(&state, owner, chat)?;
    }
    FileAdded::check_name(&name)
        .and_then(|()| FileAdded::check_media_type(&media_type))
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let file_limit = neha::file::MAX_FILE_BYTES;
    let (_reservation, max_bytes) = context
        .files
        .quota
        .reserve_capacity(context.core.store.backend(), 1, file_limit)
        .await?;
    let stored = match context.files.blobs.put_stream(stream, max_bytes).await {
        Ok(stored) => stored,
        Err(BlobsError::FileTooLarge) => {
            if max_bytes < file_limit {
                return Err(context.files.quota.quota_error());
            }
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a File must be at most 100 MB",
            ));
        }
        Err(BlobsError::Upload(_)) => {
            return Err(ApiError::invalid_argument(
                "the request body could not be read",
            ));
        }
        Err(error) => return Err(error.into()),
    };

    Ok(PreparedFile {
        name,
        media_type,
        sha256: stored.sha256,
        size: stored.size,
        _reservation,
    })
}

/// Rechecks permission, then deduplicates and records one prepared File.
///
/// The caller holds the Chat's upload lock and, for a Group or Bot Chat, the
/// corresponding Group or Bot lock across this permission check and append.
pub(crate) async fn record_prepared_file(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    owner: Id,
    author: Author,
    chat: Id,
    prepared: PreparedFile,
) -> Result<Outcome, ApiError> {
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        require_file_post(&state, owner, chat)?;
    }
    let PreparedFile {
        name,
        media_type,
        sha256,
        size,
        _reservation,
    } = prepared;
    // A retried upload answers with the File it already recorded: the same
    // bytes, name, and type in the same Chat are the same File.
    let recorded = store
        .reader()
        .file_by_sha256(chat, sha256.clone(), name.clone(), media_type.clone())
        .await
        .map_err(store_error)?;
    if let Some(recorded) = recorded {
        return Outcome::read(recorded);
    }
    let data = FileAdded {
        file: Id::new(),
        chat,
        name,
        media_type,
        size,
        sha256,
    };
    // A Bot's File acts for the User the run works for; a User's File has no
    // separate acting User.
    let draft = file_added(
        author,
        matches!(author, Author::Bot(_)).then_some(owner),
        &data,
    );
    let appended = append(
        store,
        owner,
        Id::new(),
        format!("file.add:{}", data.sha256),
        vec![draft],
        None,
        None,
    )
    .await?;
    let Some(event) = appended.events.first() else {
        return Err(ApiError::internal("the File was not recorded"));
    };
    let summary = FileSummary {
        id: data.file,
        chat: data.chat,
        name: data.name,
        media_type: data.media_type,
        size: data.size,
        sha256: data.sha256,
        author: event.author,
        acting: event.acting,
        at: event.at,
        seq: event.seq,
    };

    Outcome::typed(Some(event.seq), summary, Vec::new(), appended.events)
}

fn require_file_post(state: &State, owner: Id, chat: Id) -> Result<(), ApiError> {
    if !state.reads_conversation(chat, owner) {
        return Err(ApiError::not_found("no such Conversation"));
    }
    if state.container_archived(chat) {
        let label = match state.container_kind(chat) {
            Some(neha_record::state::ContainerKind::Group) => "the Group is archived",
            _ => "the Board is archived",
        };
        return Err(ApiError::conflict(label));
    }
    if state.is_threaded_container(chat)
        && !state
            .container_role(chat, owner)
            .is_some_and(|role| role.includes(GroupRole::Post))
    {
        return Err(ApiError::forbidden("a Group reader cannot post a File"));
    }

    Ok(())
}

/// Lists every Chat the caller owns, with its Bot's current identity and latest Message preview.
pub(crate) async fn chat_list(
    context: &ChatsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let mut chats: Vec<ChatListEntry> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut backgrounds = state.background_for_chats(Some(account.id));
        state
            .chats
            .values()
            .filter(|chat| chat.owner == account.id)
            .map(|chat| {
                let bot = state
                    .bots
                    .get(&chat.bot)
                    .expect("a Chat names an existing Bot");
                ChatListEntry {
                    id: chat.id,
                    owner: chat.owner,
                    bot: chat.bot,
                    status: chat.status,
                    active_run: chat.active_run,
                    plan: chat.plan,
                    work_plan_summary: chat.work_plan_summary.clone(),
                    waiting: chat.waiting.clone(),
                    bot_name: bot.name.clone(),
                    bot_picture: bot.picture,
                    bot_usable: state.can_use_bot(chat.bot, account.id).is_some(),
                    background: Some(backgrounds.remove(&chat.id).unwrap_or_default()),
                    last_message_preview: None,
                }
            })
            .collect()
    };
    let chat_ids = chats.iter().map(|chat| chat.id).collect::<Vec<_>>();
    let mut previews = context
        .core
        .store
        .reader()
        .last_message_previews(&chat_ids)
        .await
        .map_err(store_error)?;
    for chat in &mut chats {
        chat.last_message_preview = previews.remove(&chat.id);
    }
    read_json(context.core.state, |state| {
        chats.retain(|chat| state.owned_chat(chat.id, account.id).is_some());
        Ok(chats)
    })
}

/// Loads active Tasks bound to any of `active_runs`, keyed by Run ID.
async fn load_tasks_for_active_runs(
    context: &ChatsEnv<'_>,
    active_runs: &[Id],
) -> Result<std::collections::HashMap<Id, neha_record::state::TaskView>, ApiError> {
    if active_runs.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let tasks = context
        .core
        .store
        .reader()
        .tasks_for_active_runs(active_runs)
        .await
        .map_err(store_error)?;
    Ok(tasks
        .into_iter()
        .filter_map(|task| task.active_run.map(|run| (run, task)))
        .collect())
}

/// Lists the caller's Chats and Groups as Conversations, with latest Message previews.
pub(crate) async fn conversation_list(
    context: &ChatsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let (mut conversations, preview_ids, active_run_ids) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut backgrounds = state.background_for_chats(Some(account.id));
        let mut conversations = Vec::new();
        let mut preview_ids = Vec::new();
        let mut active_run_ids = Vec::new();
        for chat in state.chats.values().filter(|chat| {
            chat.owner == account.id && state.can_use_bot(chat.bot, account.id).is_some()
        }) {
            let mut chat = chat.clone();
            chat.background = Some(backgrounds.remove(&chat.id).unwrap_or_default());
            preview_ids.push(chat.id);
            conversations.push(ConversationView::Chat(chat));
        }
        for id in &state.group_order {
            if let Some(group) = state.reads_group(*id, account.id) {
                let mut group = group.listed();
                group.background = Some(backgrounds.remove(&group.id).unwrap_or_default());
                active_run_ids.extend(group.active_runs.iter().map(|summary| summary.run));
                preview_ids.push(group.id);
                conversations.push(ConversationView::Group(group));
            }
        }
        for id in state.boards.keys() {
            if let Some(board) = state.reads_board(*id, account.id) {
                conversations.push(ConversationView::Board(board.listed()));
            }
        }
        (conversations, preview_ids, active_run_ids)
    };
    let mut groups: Vec<neha_record::state::GroupView> = conversations
        .iter()
        .filter_map(|conversation| match conversation {
            ConversationView::Group(group) => Some(group.clone()),
            _ => None,
        })
        .collect();
    decorate_group_work_plans(context.core.store, context.core.state, &mut groups).await?;
    let mut decorated = groups.into_iter();
    for conversation in &mut conversations {
        if let ConversationView::Group(group) = conversation {
            *group = decorated.next().expect("one decorated Group");
        }
    }
    let mut previews = context
        .core
        .store
        .reader()
        .last_message_previews(&preview_ids)
        .await
        .map_err(store_error)?;
    let tasks_by_run = load_tasks_for_active_runs(context, &active_run_ids).await?;
    let archived_task_groups = context
        .core
        .store
        .reader()
        .archived_task_groups(
            &conversations
                .iter()
                .filter_map(|conversation| match conversation {
                    ConversationView::Group(group) => Some(group.id),
                    ConversationView::Board(board) if board.standalone => Some(board.board),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )
        .await
        .map_err(store_error)?;
    for conversation in &mut conversations {
        match conversation {
            ConversationView::Chat(chat) => {
                chat.last_message_preview = previews.remove(&chat.id);
            }
            ConversationView::Group(group) => {
                group.last_message_preview = previews.remove(&group.id);
                if archived_task_groups.contains(&group.id) {
                    group.has_archived_tasks = Some(true);
                }
            }
            ConversationView::Board(board) => {
                if archived_task_groups.contains(&board.board) {
                    board.has_archived_tasks = Some(true);
                }
            }
        }
    }
    read_json(context.core.state, |state| {
        conversations.retain(|conversation| match conversation {
            ConversationView::Chat(chat) => {
                state.owned_chat(chat.id, account.id).is_some()
                    && state.can_use_bot(chat.bot, account.id).is_some()
            }
            ConversationView::Group(group) => state.reads_group(group.id, account.id).is_some(),
            ConversationView::Board(board) => state.reads_board(board.board, account.id).is_some(),
        });
        for conversation in &mut conversations {
            if let ConversationView::Group(group) = conversation {
                state.annotate_group_run_stop(&mut group.active_runs, &tasks_by_run, account.id);
            }
        }
        Ok(conversations)
    })
}

/// Lists the Groups the caller may read, with latest Message previews.
pub(crate) async fn group_list(
    context: &ChatsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let mut groups = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut backgrounds = state.background_for_chats(Some(account.id));
        state
            .group_order
            .iter()
            .filter_map(|id| state.reads_group(*id, account.id))
            .map(|group| {
                let mut group = group.listed();
                group.background = Some(backgrounds.remove(&group.id).unwrap_or_default());
                group
            })
            .collect::<Vec<_>>()
    };
    decorate_group_work_plans(context.core.store, context.core.state, &mut groups).await?;
    let group_ids = groups.iter().map(|group| group.id).collect::<Vec<_>>();
    let active_run_ids = groups
        .iter()
        .flat_map(|group| group.active_runs.iter().map(|summary| summary.run))
        .collect::<Vec<_>>();
    let mut previews = context
        .core
        .store
        .reader()
        .last_message_previews(&group_ids)
        .await
        .map_err(store_error)?;
    let tasks_by_run = load_tasks_for_active_runs(context, &active_run_ids).await?;
    let archived_groups = context
        .core
        .store
        .reader()
        .archived_task_groups(&group_ids)
        .await
        .map_err(store_error)?;
    for group in &mut groups {
        group.last_message_preview = previews.remove(&group.id);
        if archived_groups.contains(&group.id) {
            group.has_archived_tasks = Some(true);
        }
    }
    read_json(context.core.state, |state| {
        groups.retain(|group| state.reads_group(group.id, account.id).is_some());
        for group in &mut groups {
            state.annotate_group_run_stop(&mut group.active_runs, &tasks_by_run, account.id);
        }
        Ok(groups)
    })
}

/// Reads one Group the caller may see.
pub(crate) async fn group_show(
    context: &ChatsEnv<'_>,
    account: &Account,
    group: Id,
) -> Result<Outcome, ApiError> {
    let mut view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let group = state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let mut view = group.clone();
        view.canvas_present = Some(
            view.canvas
                .as_ref()
                .is_some_and(|canvas| !canvas.content.trim().is_empty()),
        );
        view.background = Some(state.background_for_chat(view.id, Some(account.id)));
        view
    };
    let archived = context
        .core
        .store
        .reader()
        .archived_task_groups(&[group])
        .await
        .map_err(store_error)?;
    if archived.contains(&group) {
        view.has_archived_tasks = Some(true);
    }
    let mut group_view = vec![view];
    decorate_group_work_plans(context.core.store, context.core.state, &mut group_view).await?;
    let mut view = group_view.pop().expect("one group");
    let active_run_ids = view
        .active_runs
        .iter()
        .map(|summary| summary.run)
        .collect::<Vec<_>>();
    let tasks_by_run = load_tasks_for_active_runs(context, &active_run_ids).await?;
    read_json(context.core.state, |state| {
        if state.reads_group(group, account.id).is_none() {
            return Err(ApiError::not_found("no such Group"));
        }
        state.annotate_group_run_stop(&mut view.active_runs, &tasks_by_run, account.id);
        Ok(view)
    })
}

/// Saves a Group's shared Markdown Canvas.
///
/// The caller supplies the revision it read (`0` when no Canvas exists); the
/// save must name exactly the next one. A save that lost the race is refused
/// with a Conflict that names the current revision and who wrote it, so the
/// client reloads and retries instead of overwriting the other writer.
pub(crate) async fn group_canvas_save(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    expected_revision: u64,
    content: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _group_lock = context.core.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    if content.len() > MAX_GROUP_CANVAS_BYTES {
        return Err(ApiError::invalid_argument(format!(
            "a Canvas holds at most {MAX_GROUP_CANVAS_BYTES} bytes"
        )));
    }
    if content.contains('\0') {
        return Err(ApiError::invalid_argument("a Canvas cannot contain NUL"));
    }
    let revision = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // An unreadable Group is not found here; only a reader learns that it
        // exists but may not write.
        let group_view = state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if group_view.archived {
            return Err(ApiError::conflict("the Group is archived"));
        }
        if !state
            .group_role(group, account.id)
            .is_some_and(|role| role.includes(GroupRole::Post))
        {
            return Err(ApiError::forbidden("the User cannot post in the Group"));
        }
        let canvas = group_view.canvas.as_ref();
        let current = canvas.map_or(0, |canvas| canvas.revision);
        if expected_revision != current {
            let saved = canvas.map_or_else(
                || "(revision 0, updated_by nobody)".to_owned(),
                |canvas| {
                    let who = match canvas.updated_by {
                        Author::User(id) => format!("user {id}"),
                        Author::Bot(id) => format!("bot {id}"),
                    };
                    format!("(revision {}, updated_by {who})", canvas.revision)
                },
            );
            return Err(ApiError::conflict(format!(
                "the Canvas is at {saved}; expected revision {expected_revision}. \
                 Reload the Canvas and retry."
            )));
        }
        current + 1
    };
    let at = context.core.expiry.clock().now();
    let updated_by = Author::User(account.id);
    let mut result = serde_json::to_value(neha_record::state::CanvasView {
        revision,
        content: content.clone(),
        updated_at: at,
        updated_by,
    })
    .map_err(json_error)?;
    // A replay reads the owner from the recorded result, the same as every
    // other command a client may retry.
    if let Some(object) = result.as_object_mut() {
        object.insert("user".to_owned(), json!(account.id));
    }
    let draft = EventDraft::new(
        EventKind::GroupCanvasSaved,
        Author::User(account.id),
        serde_json::to_value(GroupCanvasSaved {
            group,
            revision,
            content,
        })
        .map_err(json_error)?,
    );
    let appended = context
        .core
        .store
        .append(
            neha_record_sql::store::AppendRequest::new(command_id, fingerprint, vec![draft])
                .with_actor(account.id)
                .with_result(result.clone())
                .with_at(at),
        )
        .await
        .map_err(store_error)?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Sets one principal's role in a Group.
pub(crate) async fn group_grant_set(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    principal: GroupPrincipal,
    role: GroupRole,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (affected, was_shared) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .groups
            .get(&group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let Some(held) = state.group_role(group, account.id) else {
            return Err(ApiError::not_found("no such Group"));
        };
        if !held.includes(GroupRole::Manage) {
            return Err(ApiError::forbidden("only a Group manager sets a role"));
        }
        if view.archived {
            return Err(ApiError::conflict("the Group is archived"));
        }
        let mut affected: Option<StopGroup> = None;
        match principal {
            GroupPrincipal::User { id } => {
                if id == view.owner {
                    return Err(ApiError::invalid_argument(
                        "the Group Owner's role is implicit",
                    ));
                }
                if !state.users.contains_key(&id) {
                    return Err(ApiError::invalid_argument(format!("no such User: {id}")));
                }
                let after = role.max(view.everyone.unwrap_or(GroupRole::Read));
                if state
                    .group_role(group, id)
                    .is_some_and(|before| before.includes(GroupRole::Post))
                    && !after.includes(GroupRole::Post)
                {
                    affected = Some(StopGroup::User(id));
                }
            }
            GroupPrincipal::Bot { id } => {
                if role != GroupRole::Post {
                    return Err(ApiError::invalid_argument("a Bot holds Post"));
                }
                let already_member = view
                    .members
                    .iter()
                    .any(|member| matches!(member.member, GroupMemberRef::Bot { id: held } if held == id));
                require_group_bot_access(
                    &state,
                    id,
                    account.id,
                    !already_member && state.is_shared_container(group),
                )?;
                if !already_member
                    && view
                        .members
                        .iter()
                        .filter(|member| matches!(member.member, GroupMemberRef::Bot { .. }))
                        .count()
                        >= 10
                {
                    return Err(ApiError::invalid_argument("a Group holds at most ten Bots"));
                }
            }
            GroupPrincipal::Everyone => {
                if role == GroupRole::Manage {
                    return Err(ApiError::invalid_argument(
                        "everyone holds Read or Post, never Manage",
                    ));
                }
                if !role.includes(GroupRole::Post)
                    && view
                        .everyone
                        .is_some_and(|held| held.includes(GroupRole::Post))
                {
                    let explicit_post = view
                        .members
                        .iter()
                        .filter_map(|member| match member.member {
                            GroupMemberRef::User { id }
                                if member.role.includes(GroupRole::Post) =>
                            {
                                Some(id)
                            }
                            _ => None,
                        })
                        .collect::<HashSet<_>>();
                    affected = Some(StopGroup::Everyone {
                        owner: view.owner,
                        explicit_post,
                    });
                }
            }
        }
        (affected, state.is_shared_container(group))
    };
    let (mut drafts, _guards) = match &affected {
        Some(StopGroup::User(id)) => {
            end_group_runs(context, group, |run| run.acting == *id).await?
        }
        Some(StopGroup::Everyone {
            owner,
            explicit_post,
        }) => {
            end_group_runs(context, group, |run| {
                run.acting != *owner && !explicit_post.contains(&run.acting)
            })
            .await?
        }
        None => (Vec::new(), Vec::new()),
    };
    let draft = EventDraft::new(
        EventKind::GroupGrantSet,
        Author::User(account.id),
        serde_json::to_value(GroupGrantSet {
            group,
            principal,
            role,
        })
        .map_err(json_error)?,
    );
    let result = serde_json::to_value(GroupGrantSetResult {
        group,
        user: account.id,
        principal: Some(principal),
        role: Some(role),
    })
    .map_err(json_error)?;
    drafts.push(draft);
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    super::cleanup::release_ended_executions(
        context.core.runs,
        context.computers.screens,
        &appended.events,
    );
    // A Group that just became shared stops the background processes its Bots
    // kept on Granted Computers; Home Computer processes keep running.
    if !was_shared && {
        context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .is_shared_container(group)
    } {
        crate::commands::cleanup::stop_granted_computer_background_processes(
            context.core,
            &context.cleanup,
            group,
        )
        .await;
    }
    // Lowering a Group role ends the background processes of the Users who
    // lost Post as well as the Runs the cascade above stopped. An Owner and an
    // explicitly retained Post holder keep theirs.
    if let Some(affected) = affected {
        affected.stop_processes(context, group).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Revokes one principal's role in a Group.
pub(crate) async fn group_grant_revoke(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    principal: GroupPrincipal,
) -> Result<Outcome, ApiError> {
    match principal {
        GroupPrincipal::User { id } => {
            remove_group_member(
                context,
                account,
                command_id,
                fingerprint,
                group,
                GroupMemberRef::User { id },
                id == account.id,
            )
            .await
        }
        GroupPrincipal::Bot { id } => {
            remove_group_member(
                context,
                account,
                command_id,
                fingerprint,
                group,
                GroupMemberRef::Bot { id },
                false,
            )
            .await
        }
        GroupPrincipal::Everyone => {
            revoke_everyone(context, account, command_id, fingerprint, group).await
        }
    }
}

async fn revoke_everyone(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let affected = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .groups
            .get(&group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let Some(held) = state.group_role(group, account.id) else {
            return Err(ApiError::not_found("no such Group"));
        };
        if !held.includes(GroupRole::Manage) {
            return Err(ApiError::forbidden("only a Group manager revokes a role"));
        }
        if view.everyone.is_none() {
            return Err(ApiError::invalid_argument(
                "everyone holds no role in the Group",
            ));
        }
        let mut affected = None;
        if view
            .everyone
            .is_some_and(|held| held.includes(GroupRole::Post))
        {
            let explicit_post = view
                .members
                .iter()
                .filter_map(|member| match member.member {
                    GroupMemberRef::User { id } if member.role.includes(GroupRole::Post) => {
                        Some(id)
                    }
                    _ => None,
                })
                .collect::<HashSet<_>>();
            affected = Some(StopGroup::Everyone {
                owner: view.owner,
                explicit_post,
            });
        }
        affected
    };
    let (mut drafts, _guards) = match &affected {
        Some(StopGroup::Everyone {
            owner,
            explicit_post,
        }) => {
            end_group_runs(context, group, |run| {
                run.acting != *owner && !explicit_post.contains(&run.acting)
            })
            .await?
        }
        Some(StopGroup::User(id)) => {
            end_group_runs(context, group, |run| run.acting == *id).await?
        }
        None => (Vec::new(), Vec::new()),
    };
    let draft = EventDraft::new(
        EventKind::GroupGrantRevoked,
        Author::User(account.id),
        serde_json::to_value(GroupGrantRevoked {
            group,
            principal: GroupPrincipal::Everyone,
        })
        .map_err(json_error)?,
    );
    let result = serde_json::to_value(GroupGrantRevokeResult {
        group,
        user: account.id,
        principal: Some(GroupPrincipal::Everyone),
    })
    .map_err(json_error)?;
    drafts.push(draft);
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    super::cleanup::release_ended_executions(
        context.core.runs,
        context.computers.screens,
        &appended.events,
    );
    // Revoking the Everyone Grant lowers every User who held only that role.
    // Their background processes in the Group end now, too; the Owner's and
    // explicitly retained Users' processes stay.
    if let Some(affected) = affected {
        affected.stop_processes(context, group).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Sets how one Bot answers new Messages in a Group.
pub(crate) async fn group_bot_subscribe(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    bot: Id,
    subscription: GroupBotSubscription,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _group = context.core.locks.groups().lock_many(&[group]).await;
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
        let view = state
            .groups
            .get(&group)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let Some(held) = state.group_role(group, account.id) else {
            return Err(ApiError::not_found("no such Group"));
        };
        if !held.includes(GroupRole::Manage) {
            return Err(ApiError::forbidden(
                "only a Group manager sets a subscription",
            ));
        }
        if view.archived {
            return Err(ApiError::conflict("the Group is archived"));
        }
        if state.bot_role(group, bot).is_none() {
            return Err(ApiError::not_found("no such Group Bot"));
        }
    }
    let draft = EventDraft::new(
        EventKind::GroupBotSubscriptionSet,
        Author::User(account.id),
        serde_json::to_value(GroupBotSubscriptionSet {
            group,
            bot,
            subscription,
        })
        .map_err(json_error)?,
    );
    let result = serde_json::to_value(GroupBotSubscribeResult {
        group,
        bot,
        subscription,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lists a Group's Threads, most recently active first.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn group_threads_list(
    context: &ChatsEnv<'_>,
    account: &Account,
    group: Id,
    archived: Option<neha::surface::ArchiveFilter>,
    limit: Option<usize>,
    before_seq: Option<Seq>,
    before_thread: Option<Id>,
    threads: Option<Vec<Id>>,
) -> Result<Outcome, ApiError> {
    let archived = archived.unwrap_or_default();
    if threads.is_some() && (limit.is_some() || before_seq.is_some() || before_thread.is_some()) {
        return Err(ApiError::invalid_argument(
            "name either threads or a page, not both",
        ));
    }
    {
        // Refuse an unreadable Group before reading its directory.
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.is_threaded_container(group) || !state.reads_container(group, account.id) {
            return Err(ApiError::not_found("no such Group"));
        }
    }
    let named_threads = threads.is_some();
    let threads = match threads {
        Some(ids) => {
            if ids.is_empty() {
                return Err(ApiError::invalid_argument(
                    "threads must name at least one Thread",
                ));
            }
            if ids.len() > neha::surface::MAX_GROUP_THREAD_IDS {
                return Err(ApiError::invalid_argument(format!(
                    "threads must name at most {} Threads",
                    neha::surface::MAX_GROUP_THREAD_IDS
                )));
            }
            let mut ids = ids;
            ids.sort_unstable();
            ids.dedup();
            let mut selected: Vec<_> = context
                .core
                .store
                .reader()
                .threads_by_ids(&ids)
                .await
                .map_err(store_error)?
                .into_iter()
                .filter(|snapshot| {
                    snapshot.thread.chat == group
                        && match archived {
                            neha::surface::ArchiveFilter::Exclude => {
                                snapshot.thread.archived_at.is_none()
                            }
                            neha::surface::ArchiveFilter::Only => {
                                snapshot.thread.archived_at.is_some()
                            }
                            neha::surface::ArchiveFilter::Include => true,
                        }
                })
                .collect();
            // The page order is part of the answer contract, so named Threads
            // arrive newest-active first just like a directory page.
            selected.sort_by(|left, right| {
                right
                    .thread
                    .last_activity_seq
                    .cmp(&left.thread.last_activity_seq)
                    .then_with(|| right.thread.id.cmp(&left.thread.id))
            });
            selected
        }
        None => {
            if before_seq.is_some() != before_thread.is_some() {
                return Err(ApiError::invalid_argument(
                    "before_seq and before_thread travel together",
                ));
            }
            if limit == Some(0) {
                return Err(ApiError::invalid_argument(
                    "limit must be greater than zero",
                ));
            }
            let effective_limit = limit
                .unwrap_or(neha::surface::DEFAULT_GROUP_THREAD_LIST_LIMIT)
                .min(neha::surface::MAX_GROUP_THREAD_LIST_LIMIT);
            context
                .core
                .store
                .reader()
                .threads_for_group_page(
                    group,
                    archived,
                    before_seq.zip(before_thread),
                    Some(effective_limit),
                )
                .await
                .map_err(store_error)?
        }
    };
    let mut next_wake_by_thread: std::collections::HashMap<Id, neha::time::Timestamp> =
        std::collections::HashMap::new();
    for row in context
        .core
        .store
        .deferred_wakes()
        .pending_deferred_wakes_for_chat(group)
        .await
        .map_err(store_error)?
    {
        if let (Some(thread), Some(due_at)) = (row.thread_id, row.due_at) {
            next_wake_by_thread
                .entry(thread)
                .and_modify(|earliest| {
                    if due_at < *earliest {
                        *earliest = due_at;
                    }
                })
                .or_insert(due_at);
        }
    }
    read(context.core.state, |state| {
        if !state.is_threaded_container(group) || !state.reads_container(group, account.id) {
            return Err(ApiError::not_found("no such Group"));
        }
        let threads = threads
            .into_iter()
            .map(|snapshot| {
                let thread_id = snapshot.thread.id;
                let background =
                    state.background_for_thread(group, snapshot.thread.id, Some(account.id));
                neha_record::state::ThreadSummary {
                    thread: snapshot.thread,
                    status: snapshot.status,
                    background: Some(background),
                    next_wake_at: next_wake_by_thread.get(&thread_id).copied(),
                    work_plan: named_threads.then_some(snapshot.work_plan).flatten(),
                }
            })
            .collect::<Vec<_>>();
        serde_json::to_value(threads).map_err(json_error)
    })
}

/// Clears stale work progress on a 1:1 Chat or a plain Group/Board Thread.
///
/// A Task-bound Thread refuses because its progress follows the Task's own
/// completion, cancellation, or archival; an active Run owns its progress and
/// refuses too, and an archived Group, Board, or Thread refuses because its
/// work is no longer live. The clear records a `PlanUpdated` event with no Run
/// and an empty list, leaving Messages and history untouched; a surface with
/// no plan is already clear and records nothing.
pub(crate) async fn work_plan_clear(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    chat: Id,
    thread: Option<Id>,
) -> Result<Outcome, ApiError> {
    let _group_lock = if thread.is_some() {
        Some(context.core.locks.groups().lock_many(&[chat]).await)
    } else {
        None
    };
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let chat_has_plan = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(thread) = thread {
            if !state.is_threaded_container(chat) || !state.reads_container(chat, account.id) {
                return Err(ApiError::not_found("no such Thread"));
            }
            if !state
                .container_role(chat, account.id)
                .is_some_and(|role| role.includes(GroupRole::Post))
            {
                return Err(ApiError::forbidden(
                    "only a member who may post clears work progress",
                ));
            }
            if state.container_archived(chat) {
                let label = match state.container_kind(chat) {
                    Some(neha_record::state::ContainerKind::Group) => "the Group is archived",
                    _ => "the Board is archived",
                };
                return Err(ApiError::conflict(label));
            }
            if state.runs.values().any(|run| {
                run.chat == chat
                    && run.status.is_active()
                    && run.thread_id.unwrap_or(run.message) == thread
            }) {
                return Err(ApiError::conflict(
                    "the Bot working in this Thread owns its progress; wait for the Run to finish",
                ));
            }
            true
        } else {
            let Some(view) = state.owned_chat(chat, account.id) else {
                return Err(ApiError::not_found("no such Chat"));
            };
            if state
                .runs
                .values()
                .any(|run| run.chat == chat && run.status.is_active())
            {
                return Err(ApiError::conflict(
                    "the Bot working in this Chat owns its progress; wait for the Run to finish",
                ));
            }
            view.work_plan.is_some()
        }
    };
    let has_plan = if let Some(thread) = thread {
        let snapshot = context
            .core
            .store
            .reader()
            .thread(Some(chat), thread)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("no such Thread"))?;
        if snapshot.archived_at.is_some() {
            return Err(ApiError::conflict("the Thread is archived"));
        }
        let bound = context
            .core
            .store
            .reader()
            .task_for_thread(chat, thread)
            .await
            .map_err(store_error)?;
        if bound.is_some() {
            return Err(ApiError::conflict(
                "this Thread is bound to a Task; complete, cancel, or archive the Task instead",
            ));
        }
        snapshot.work_plan.is_some()
    } else {
        chat_has_plan
    };
    let result = serde_json::to_value(WorkPlanClearResult {
        chat,
        thread,
        cleared: true,
    })
    .map_err(json_error)?;
    if !has_plan {
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let draft = EventDraft::new(
        EventKind::PlanUpdated,
        Author::User(account.id),
        serde_json::to_value(PlanUpdated {
            chat,
            thread,
            run: None,
            step: None,
            call: None,
            entries: Vec::new(),
        })
        .map_err(json_error)?,
    );
    let appended = append_request(
        context.core.store,
        neha_record_sql::store::AppendRequest::new(command_id, fingerprint, vec![draft])
            .with_actor(account.id)
            .with_result(result.clone()),
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lists the Files in a Conversation the caller may read (bounded newest-first window returned in ascending seq order).
pub(crate) async fn file_list(
    context: &ChatsEnv<'_>,
    account: &Account,
    chat: Id,
    before_seq: Option<Seq>,
    limit: Option<usize>,
) -> Result<Outcome, ApiError> {
    if limit == Some(0) {
        return Err(ApiError::invalid_argument("limit must be at least 1"));
    }
    let effective_limit = limit
        .unwrap_or(neha::surface::DEFAULT_FILE_LIST_LIMIT)
        .min(neha::surface::MAX_FILE_LIST_LIMIT);
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(chat, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let files = context
        .core
        .store
        .reader()
        .files_page(chat, before_seq, effective_limit)
        .await
        .map_err(store_error)?;
    read(context.core.state, |state| {
        if !state.reads_container(chat, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        serde_json::to_value(files).map_err(json_error)
    })
}

fn validate_message_page_params(
    from: Option<Seq>,
    before_seq: Option<Seq>,
    limit: Option<usize>,
    thread: Option<Id>,
    roots_only: bool,
    message: Option<Id>,
) -> Result<usize, ApiError> {
    if limit == Some(0) {
        return Err(ApiError::invalid_argument("limit must be at least 1"));
    }
    if from.is_some() && before_seq.is_some() {
        return Err(ApiError::invalid_argument(
            "from and before_seq are mutually exclusive",
        ));
    }
    if roots_only && thread.is_some() {
        return Err(ApiError::invalid_argument(
            "roots_only and thread are mutually exclusive",
        ));
    }
    if message.is_some()
        && (from.is_some()
            || before_seq.is_some()
            || limit.is_some()
            || thread.is_some()
            || roots_only)
    {
        return Err(ApiError::invalid_argument(
            "message cannot be combined with cursor or filter parameters",
        ));
    }
    Ok(limit
        .unwrap_or(neha::surface::DEFAULT_MESSAGE_PAGE_LIMIT)
        .min(neha::surface::MAX_MESSAGE_PAGE_LIMIT))
}

#[derive(serde::Serialize)]
struct BorrowedMessagePage<'a> {
    messages: &'a [neha_record::state::MessageView],
    has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    older_cursor: Option<Seq>,
}

fn borrowed_message_page<'a>(
    messages: &'a [neha_record::state::MessageView],
    has_more: bool,
    forward: bool,
    single_message: bool,
) -> BorrowedMessagePage<'a> {
    let older_cursor = (!forward && !single_message && has_more)
        .then(|| messages.first().map(|m| m.seq))
        .flatten();
    BorrowedMessagePage {
        messages,
        has_more,
        older_cursor,
    }
}

/// Trims a Message page when oversized payloads would exceed the WebSocket
/// command frame ceiling, keeping at least one Message and updating pagination
/// metadata so the caller can fetch the rest cleanly. Runs outside any `State`
/// lock and inspects borrowed slices without cloning `MessageView`s per iteration.
fn build_message_page(
    messages: Vec<neha_record::state::MessageView>,
    mut has_more: bool,
    forward: bool,
    single_message: bool,
) -> Result<serde_json::Value, ApiError> {
    let mut start = 0usize;
    let mut end = messages.len();
    loop {
        let slice = &messages[start..end];
        let page = borrowed_message_page(slice, has_more, forward, single_message);
        let encoded = serde_json::to_vec(&page).map_err(json_error)?;
        if encoded.len() <= super::MAX_COMMAND_RESULT_BYTES || slice.len() <= 1 {
            return serde_json::to_value(page).map_err(json_error);
        }
        let drop_count = (slice.len() / 2).max(1);
        if forward {
            end -= drop_count;
        } else {
            start += drop_count;
        }
        has_more = true;
    }
}

/// Reads a bounded page (or one targeted Message) of a Chat's Messages.
pub(crate) async fn chat_read(
    context: &ChatsEnv<'_>,
    account: &Account,
    chat: Id,
    from: Option<Seq>,
    before_seq: Option<Seq>,
    limit: Option<usize>,
    message: Option<Id>,
) -> Result<Outcome, ApiError> {
    let effective_limit =
        validate_message_page_params(from, before_seq, limit, None, false, message)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_chat(chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    }
    let page = context
        .core
        .store
        .reader()
        .message_page(neha_record::store::read::MessagePageQuery {
            chat,
            thread: None,
            roots_only: false,
            after: from,
            before: before_seq,
            message,
            limit: effective_limit,
        })
        .await
        .map_err(store_error)?;
    let mut messages = page.messages;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_chat(chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    }
    fill_run_summaries(
        context.core.store,
        context.core.state,
        account.id,
        context.computers.links,
        &mut messages,
    )
    .await?;
    crate::commands::task_status::enrich_task_status_cards(
        context.core.store,
        context.core.state,
        account.id,
        &mut messages,
    )
    .await?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_chat(chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    }
    let result = build_message_page(messages, page.has_more, from.is_some(), message.is_some())?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Reads a bounded page (or one targeted Message) of a Conversation's Messages.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn conversation_read(
    context: &ChatsEnv<'_>,
    account: &Account,
    conversation: Id,
    from: Option<Seq>,
    thread: Option<Id>,
    before_seq: Option<Seq>,
    limit: Option<usize>,
    roots_only: bool,
    message: Option<Id>,
) -> Result<Outcome, ApiError> {
    let effective_limit =
        validate_message_page_params(from, before_seq, limit, thread, roots_only, message)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(conversation, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let thread_exists = match thread {
        Some(thread) => context
            .core
            .store
            .reader()
            .thread(Some(conversation), thread)
            .await
            .map_err(store_error)?
            .is_some(),
        None => true,
    };
    let page = context
        .core
        .store
        .reader()
        .message_page(neha_record::store::read::MessagePageQuery {
            chat: conversation,
            thread,
            roots_only,
            after: from,
            before: before_seq,
            message,
            limit: effective_limit,
        })
        .await
        .map_err(store_error)?;
    let mut messages = page.messages;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(conversation, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        if thread.is_some() && !thread_exists {
            return Err(ApiError::not_found("no such Thread"));
        }
    }
    fill_run_summaries(
        context.core.store,
        context.core.state,
        account.id,
        context.computers.links,
        &mut messages,
    )
    .await?;
    crate::commands::task_status::enrich_task_status_cards(
        context.core.store,
        context.core.state,
        account.id,
        &mut messages,
    )
    .await?;
    let is_threaded = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(conversation, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        if thread.is_some() && !thread_exists {
            return Err(ApiError::not_found("no such Thread"));
        }
        state.is_threaded_container(conversation)
    };
    if is_threaded {
        for message in &mut messages {
            message.compacted = None;
            message.compacted_summary = None;
        }
    }
    let result = build_message_page(messages, page.has_more, from.is_some(), message.is_some())?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use neha::surface::CommandCall;
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    use super::*;
    use crate::commands::execute;
    use crate::commands::fixtures::TestSpace;
    use crate::identity::{Account, Session};

    fn process_row(
        computer: Id,
        bot: Id,
        chat: Id,
        acting: Id,
        session: &str,
    ) -> BackgroundProcessRow {
        BackgroundProcessRow {
            computer_id: computer,
            session_id: session.to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: acting,
            owner_key: "owner".to_owned(),
            label: String::new(),
            command_summary: "sleep 5".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: false,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        }
    }

    struct SharedTransitionFixture {
        space: TestSpace,
        owner: Account,
        other: Account,
        home: Id,
        granted: Id,
        bot: Id,
        group: Id,
    }

    async fn shared_transition_fixture() -> SharedTransitionFixture {
        let space = TestSpace::open().await;
        let (owner, other, home, granted, bot, chat, group) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        space
            .record(
                Id::new(),
                "solo-group-shared-transition",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(other),
                        json!({"display_name": "Bo", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": home, "owner": owner, "kind": "local",
                            "workspace": "/tmp/home", "name": "Home",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": granted, "owner": owner, "kind": "local",
                            "workspace": "/tmp/granted", "name": "Granted",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot, "owner": owner, "name": "Scout",
                            "computer": home, "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerGrantAdded,
                        Author::User(owner),
                        json!({"computer": granted, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Solo"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        SharedTransitionFixture {
            space,
            owner: Account {
                id: owner,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                is_admin: true,
            },
            other: Account {
                id: other,
                display_name: "Bo".to_owned(),
                role: neha::role::Role::Member,
                is_admin: false,
            },
            home,
            granted,
            bot,
            group,
        }
    }

    fn session() -> Session {
        Session {
            id: Id::new(),
            kind: "web".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
            channel_kind: None,
        }
    }

    #[tokio::test]
    async fn sharing_a_solo_group_stops_only_processes_on_granted_computers() {
        let fixture = shared_transition_fixture().await;
        let store = &fixture.space.plane.store;
        for (computer, session) in [
            (fixture.granted, "granted-process"),
            (fixture.home, "home-process"),
        ] {
            store
                .processes()
                .insert_background_process(process_row(
                    computer,
                    fixture.bot,
                    fixture.group,
                    fixture.owner.id,
                    session,
                ))
                .await
                .unwrap();
        }
        execute(
            &fixture.space.context(),
            &fixture.owner,
            &session(),
            Id::new(),
            CommandCall::GroupMemberAdd {
                group: fixture.group,
                member: GroupMemberRef::User {
                    id: fixture.other.id,
                },
            },
        )
        .await
        .unwrap();
        assert!(
            store
                .processes()
                .background_process(fixture.granted, "granted-process".to_owned())
                .await
                .unwrap()
                .is_none(),
            "a newly shared Group stops processes on Granted Computers"
        );
        assert!(
            store
                .processes()
                .background_process(fixture.home, "home-process".to_owned())
                .await
                .unwrap()
                .is_some(),
            "a Home Computer process keeps running"
        );
    }

    #[tokio::test]
    async fn making_a_solo_group_public_stops_its_granted_computer_processes() {
        let fixture = shared_transition_fixture().await;
        let store = &fixture.space.plane.store;
        store
            .processes()
            .insert_background_process(process_row(
                fixture.granted,
                fixture.bot,
                fixture.group,
                fixture.owner.id,
                "public-group-process",
            ))
            .await
            .unwrap();
        execute(
            &fixture.space.context(),
            &fixture.owner,
            &session(),
            Id::new(),
            CommandCall::GroupGrantSet {
                group: fixture.group,
                principal: GroupPrincipal::Everyone,
                role: GroupRole::Read,
            },
        )
        .await
        .unwrap();
        assert!(
            store
                .processes()
                .background_process(fixture.granted, "public-group-process".to_owned())
                .await
                .unwrap()
                .is_none(),
            "an Everyone Grant makes the Group shared and stops its granted processes"
        );
    }
}
