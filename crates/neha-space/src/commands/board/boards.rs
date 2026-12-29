//! The Board commands: create, share, archive, edit the Canvas, delete,
//! and read, with the grant rules a standalone Board keeps.

use super::*;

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

/// The declared answer of a Board write that names only its Board.
fn board_result(board: Id) -> Result<Value, ApiError> {
    serde_json::to_value(BoardResult { board }).map_err(json_error)
}

async fn append_board_change(
    command: CommandEnvelope<'_>,
    drafts: Vec<EventDraft>,
    result: serde_json::Value,
    at: Option<neha::time::Timestamp>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    let mut request = neha_record_sql::store::AppendRequest::new(command_id, fingerprint, drafts)
        .with_actor(account.id)
        .with_result(result.clone());
    if let Some(at) = at {
        request = request.with_at(at);
    }
    let appended = context.store().append(request).await.map_err(store_error)?;
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// What one Board creation names, beyond the command it answers.
pub(crate) struct BoardCreateInput {
    /// Its name.
    pub(crate) name: String,
    /// Its description, when it has one.
    pub(crate) description: Option<String>,
    /// The Users who may post in it.
    pub(crate) users: Vec<Id>,
    /// The Bots who may post in it.
    pub(crate) bots: Vec<Id>,
    /// The Bots that may claim its unassigned Tasks.
    pub(crate) claimants: Vec<Id>,
    /// Its tags, which decide which Tasks a claimant takes.
    pub(crate) tags: Vec<String>,
    /// Whether every Member may read it.
    pub(crate) public: bool,
}

pub(crate) async fn board_create(
    command: CommandEnvelope<'_>,
    input: BoardCreateInput,
) -> Result<Outcome, ApiError> {
    let BoardCreateInput {
        name,
        description,
        users,
        bots,
        claimants,
        tags,
        public,
    } = input;
    let context = command.context;
    let owner = command.account.id;
    // A management tool that already holds this lock lent it to the context.
    let _management = context.management().await;
    if let Some(outcome) = replay_owned(
        context.store(),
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
    let description = crate::commands::check_description(description, false)?;
    let board = Id::new();
    let shared = public || users.iter().any(|user| *user != owner);
    {
        let state = context
            .state()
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
    append_board_change(command, drafts, board_result(board)?, None).await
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
    enum BoardGrantStop {
        Bot(Id),
        User(Id),
        Everyone {
            owner: Id,
            explicit_post: HashSet<Id>,
        },
    }

    let context = command.context;
    let actor = command.account.id;
    // A management tool that already holds this lock lent it to the context.
    let _management = context.management().await;
    let loses_post = role.is_none_or(|role| !role.includes(GroupRole::Post));
    // Revoking or lowering a Board Grant below Post may cancel pending
    // Approvals alongside active Runs; take `approvals` before `groups` to
    // respect the global lock order.
    let _decisions = if loses_post {
        Some(context.locks().approvals().await)
    } else {
        None
    };
    let _group = context.locks().groups().lock_many(&[board]).await;
    if let Some(mut outcome) = replay_owned(
        context.store(),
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
        drop(_decisions);
        outcome.queued = schedule_ready(context, board).await?;
        return Ok(outcome);
    }
    let was_shared;
    let stop: Option<BoardGrantStop>;
    let draft = {
        let state = context
            .state()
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
        stop = if loses_post {
            match principal {
                GroupPrincipal::Bot { id } => Some(BoardGrantStop::Bot(id)),
                GroupPrincipal::User { id } => {
                    let everyone_post = view
                        .everyone
                        .is_some_and(|role| role.includes(GroupRole::Post));
                    (!everyone_post).then_some(BoardGrantStop::User(id))
                }
                GroupPrincipal::Everyone => view
                    .everyone
                    .is_some_and(|role| role.includes(GroupRole::Post))
                    .then(|| {
                        let explicit_post = view
                            .members
                            .iter()
                            .filter_map(|grant| match grant.member {
                                GroupMemberRef::User { id }
                                    if grant.role.includes(GroupRole::Post) =>
                                {
                                    Some(id)
                                }
                                _ => None,
                            })
                            .collect::<HashSet<_>>();
                        BoardGrantStop::Everyone {
                            owner: view.owner,
                            explicit_post,
                        }
                    }),
            }
        } else {
            None
        };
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
    let mut admits = Vec::new();
    let mut gates = Vec::new();
    let mut drafts = Vec::new();
    let mut freed_bots = Vec::new();
    if let Some(stop) = &stop {
        let initial_bound = if matches!(stop, BoardGrantStop::Bot(_)) {
            Vec::new()
        } else {
            context
                .store()
                .reader()
                .bound_tasks(Some(board), None)
                .await
                .map_err(store_error)?
        };
        let bots = {
            let state = context
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let mut bots = std::collections::BTreeSet::new();
            match stop {
                BoardGrantStop::Bot(id) => {
                    bots.insert(*id);
                }
                BoardGrantStop::User(_) | BoardGrantStop::Everyone { .. } => {
                    bots.extend(state.chat_all_active_runs(board).into_iter().map(|r| r.bot));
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
                    if let Some(view) = state.boards.get(&board) {
                        bots.extend(view.members.iter().filter_map(|grant| match grant.member {
                            GroupMemberRef::Bot { id } => Some(id),
                            GroupMemberRef::User { .. } => None,
                        }));
                        bots.extend(view.claimants.iter().copied());
                    }
                }
            }
            bots.retain(|bot| state.bots.contains_key(bot));
            bots
        };
        for bot in &bots {
            admits.push(context.runs().admit(*bot).await);
        }
        for bot in bots {
            gates.push(context.runs().gate(bot).await);
        }
        if let Some(mut outcome) = replay_owned(
            context.store(),
            command.command_id,
            &command.fingerprint,
            command.account,
        )
        .await?
        {
            drop(gates);
            drop(admits);
            drop(_group);
            drop(_decisions);
            outcome.queued = schedule_ready(context, board).await?;
            return Ok(outcome);
        }
        let runs = {
            let state = context
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let mut runs = state
                .chat_all_active_runs(board)
                .into_iter()
                .filter(|run| match stop {
                    BoardGrantStop::Bot(id) => run.bot == *id,
                    BoardGrantStop::User(id) => run.acting == *id,
                    BoardGrantStop::Everyone {
                        owner,
                        explicit_post,
                    } => run.acting != *owner && !explicit_post.contains(&run.acting),
                })
                .cloned()
                .collect::<Vec<_>>();
            runs.sort_by_key(|run| run.seq);
            runs
        };
        let stopped_runs: HashSet<Id> = runs.iter().map(|run| run.id).collect();
        let mut bound_tasks: Vec<Id> = context
            .store()
            .reader()
            .bound_tasks(Some(board), None)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|task| {
                task.active_run
                    .is_some_and(|run_id| stopped_runs.contains(&run_id))
                    || match stop {
                        BoardGrantStop::Bot(id) => task.claimed_by == Some(*id),
                        BoardGrantStop::User(id) => task.owner == *id,
                        BoardGrantStop::Everyone {
                            owner,
                            explicit_post,
                        } => task.owner != *owner && !explicit_post.contains(&task.owner),
                    }
            })
            .map(|task| task.task)
            .collect();
        bound_tasks.sort_unstable();
        bound_tasks.dedup();
        // Release every Claimed/Blocked Task owned by the stopped Runs before
        // cancelling their active Runs so the commit reactor never treats a
        // cancelled child as a completed parent Run.
        for task in bound_tasks {
            drafts.push(EventDraft::new(
                EventKind::TaskStateChanged,
                Author::User(actor),
                serde_json::to_value(TaskStateChanged {
                    task,
                    state: TaskState::Ready,
                    run: None,
                    bot: None,
                    by: actor,
                    reason: None,
                })
                .map_err(json_error)?,
            ));
        }
        for run in &runs {
            drafts.extend(crate::commands::stop_end_events(context, run).await?);
        }
        freed_bots = runs
            .iter()
            .filter(|run| {
                run.subagent.is_none() && run.status == neha_record::state::RunStatus::Queued
            })
            .map(|run| run.bot)
            .collect();
        freed_bots.sort_unstable();
        freed_bots.dedup();
    }
    drafts.push(draft);
    let mut outcome = append_board_change(command, drafts, board_result(board)?, None).await?;
    if !outcome.events.is_empty() {
        crate::commands::runs::release_ended_executions(context, &outcome.events);
    }
    // A solo Board that just became shared ends the background processes its
    // Bots kept on Granted Computers; Home Computer processes keep running.
    if role.is_some()
        && !was_shared
        && matches!(
            principal,
            GroupPrincipal::User { .. } | GroupPrincipal::Everyone
        )
        && context
            .state()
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
            .state()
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
                let keep = context.state().read().ok().and_then(|state| {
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
                let everyone_post = context.state().read().ok().is_some_and(|state| {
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
                let keep = context.state().read().ok().and_then(|state| {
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
    // A new Grant or claimant (or a released Task after revoking a Bot) makes
    // an already ready Task runnable. Drop all Board/Bot locks first so
    // scheduling respects the global lock order.
    drop(gates);
    drop(admits);
    drop(_group);
    drop(_decisions);
    if !freed_bots.is_empty() {
        outcome
            .queued
            .extend(schedule_freed_bots(context, &freed_bots).await);
    }
    outcome.queued.extend(schedule_ready(context, board).await?);
    Ok(outcome)
}

/// The caller holds the container lock. Fence each Bot before re-reading its
/// active Runs and bound Tasks so neither an active child nor a deferred
/// delivery can escape its parent's archive or deletion.
pub(crate) async fn stop_container_and_append(
    command: CommandEnvelope<'_>,
    container: Id,
    task_state: TaskState,
    changes: Vec<EventDraft>,
    result: Value,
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
        .store()
        .reader()
        .subagent_runs(neha_record_sql::store::read::SubagentQuery {
            chat: Some(container),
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
            .store()
            .reader()
            .bound_tasks(Some(container), None)
            .await
            .map_err(store_error)?;
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut bots = state
            .chat_all_active_runs(container)
            .into_iter()
            .map(|run| run.bot)
            .collect::<std::collections::BTreeSet<_>>();
        bots.extend(subagent_bots);
        bots.extend(
            state
                .runs
                .values()
                .filter(|run| run.chat == container && run.subagent.is_some() && !run.delivered)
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
        if let Some(view) = state.boards.get(&container).filter(|view| view.standalone) {
            bots.extend(view.members.iter().filter_map(|grant| match grant.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            }));
            bots.extend(view.claimants.iter().copied());
        }
        if let Some(view) = state.groups.get(&container) {
            bots.extend(view.members.iter().filter_map(|grant| match grant.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            }));
        }
        bots.retain(|bot| state.bots.contains_key(bot));
        bots
    };
    let mut admits = Vec::new();
    let mut gates = Vec::new();
    for bot in &bots {
        admits.push(context.runs().admit(*bot).await);
    }
    for bot in bots {
        gates.push(context.runs().gate(bot).await);
    }
    let mut bound_tasks: Vec<Id> = context
        .store()
        .reader()
        .bound_tasks(Some(container), None)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| task.task)
        .collect();
    bound_tasks.sort_unstable();
    let runs = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs = state
            .chat_all_active_runs(container)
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
        drafts.extend(crate::commands::stop_end_events(context, run).await?);
    }
    drafts.extend(changes);
    let appended = crate::commands::append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return Ok((
            recorded_outcome(context.store(), command_id).await?,
            Vec::new(),
        ));
    }
    crate::commands::runs::release_ended_executions(context, &appended.events);
    // An archived or deleted container keeps no background process: its Thread is
    // no longer addressable, so a surviving process could never wake anyone.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.chat(container).await;
    }
    if let Some(worker) = context.worker() {
        worker.clear_deferred_wakes_for_chat(container);
    }
    // Cancelling Queued Main Runs frees concurrency slots for those Bots on
    // other containers. Running Runs wake via their pump's `Finished::Cancelled`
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

async fn stop_board_and_append(
    command: CommandEnvelope<'_>,
    board: Id,
    task_state: TaskState,
    changes: Vec<EventDraft>,
) -> Result<(Outcome, Vec<Id>), ApiError> {
    let result = board_result(board)?;
    stop_container_and_append(command, board, task_state, changes, result).await
}

pub(crate) async fn board_archive(
    command: CommandEnvelope<'_>,
    board: Id,
    archived: bool,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let _group = context.locks().groups().lock_many(&[board]).await;
    if let Some(mut outcome) = replay_owned(
        context.store(),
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
            .state()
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
    let mut outcome = append_board_change(command, vec![draft], board_result(board)?, None).await?;
    // Restoration already holds the container lock; no second scheduler is needed.
    outcome.queued = schedule_container_locked(
        context.store(),
        context.state(),
        context.runs(),
        board,
        context.config().limits.max_concurrent_runs_per_bot,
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
    let _group = context.locks().groups().lock_many(&[board]).await;
    if let Some(outcome) = replay_owned(
        context.store(),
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
            .state()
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
    let at = context.expiry().clock().now();
    let author = Author::User(command.account.id);
    let draft = EventDraft::new(
        EventKind::BoardCanvasSaved,
        author,
        serde_json::to_value(&save).map_err(json_error)?,
    );
    let result = serde_json::to_value(neha_space_api::responses::GroupCanvasSaveResult {
        canvas: CanvasView {
            revision: save.revision,
            content: save.content,
            updated_at: at,
            updated_by: author,
        },
        user: command.account.id,
    })
    .map_err(json_error)?;
    append_board_change(command, vec![draft], result, Some(at)).await
}

pub(crate) async fn board_file_delete(
    command: CommandEnvelope<'_>,
    board: Id,
    file: Id,
) -> Result<Outcome, ApiError> {
    let context = command.context;
    let _group = context.locks().groups().lock_many(&[board]).await;
    if let Some(outcome) = replay_owned(
        context.store(),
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
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_board(board, command.account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        require_writable(view)?;
    }
    let existing = context
        .store()
        .reader()
        .files_in_scope(board, vec![file])
        .await
        .map_err(store_error)?
        .remove(&file)
        .ok_or_else(|| ApiError::not_found("no such File"))?;
    {
        let state = context
            .state()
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
    let result =
        serde_json::to_value(neha_space_api::responses::BoardFileDeleteResult { board, file })
            .map_err(json_error)?;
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
    // A management tool that already holds this lock lent it to the context.
    let _management = context.management().await;
    let _group = context.locks().groups().lock_many(&[board]).await;
    if let Some(mut outcome) =
        replay_owned(context.store(), command_id, &fingerprint, account).await?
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
    let description = crate::commands::check_description(description, clear_description)?;
    {
        let state = context
            .state()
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
    let result = board_result(board)?;
    let appended = append(
        context.store(),
        account.id,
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
        let mut outcome = recorded_outcome(context.store(), command_id).await?;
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
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // The reducer clears only references that still point to this Board, never
    // a replacement made after this read.
    let group_ids = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .groups
            .keys()
            .copied()
            .chain([board])
            .collect::<Vec<_>>()
    };
    let _group_locks = context.locks().groups().lock_many(&group_ids).await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (owner, groups, members, was_public) = {
        let state = context
            .state()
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

pub(in crate::commands) fn board_list(
    context: &CommandContext<'_>,
    account: &Account,
    archived: bool,
) -> Result<Outcome, ApiError> {
    read(context.state(), |state| {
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

pub(in crate::commands) fn board_show(
    context: &CommandContext<'_>,
    account: &Account,
    board: Id,
) -> Result<Outcome, ApiError> {
    read(context.state(), |state| {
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
