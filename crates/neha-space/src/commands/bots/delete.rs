//! Deleting a Bot: the plan read under its locks, the single commit that
//! tombstones its Groups and settles its Tasks, and the cleanup that
//! follows the commit.

use super::*;

/// Deletes a Bot, stops its work, and leaves tombstones in its Groups.
pub(crate) async fn bot_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    bot_delete_inner(
        context,
        account,
        command_id,
        fingerprint,
        bot,
        Some("its Bot was deleted"),
    )
    .await
}

pub(crate) async fn bot_delete_inner(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    notice_reason: Option<&str>,
) -> Result<Outcome, ApiError> {
    if let Some(mut outcome) =
        replay_owned(context.store(), command_id, &fingerprint, account).await?
    {
        // The deletion committed before its follow-up work; a retry repeats
        // the same recorded Board set and still clears the deleted Bot's
        // channel target.
        let boards = deleted_bot_boards(&outcome.result);
        let queued = finish_deleted_bot(context, &boards, bot, &outcome.result).await?;
        outcome.queued = queued;
        return Ok(outcome);
    }
    // Deleting a Bot that may be its owner's Primary Bot waits for a
    // management write that already passed its check; the tool's own delete
    // holds the lock already and lent it to the context.
    let _management = context.management().await;
    let _library = context.library().await;
    let _decisions = context.locks().approvals().await;
    // A standalone Board holds its own Grants, claimant list, and Task
    // assignees, so its container lock serializes with the deletion too.
    let containers = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        // A Member's own delete leaves their built-in Primary Bot in place.
        // The departure cleanup (notice_reason None) is the only path that
        // disposes of a Member's Primary Bot with the rest of their assets.
        if notice_reason.is_some() && state.primary_bot(account.id) == Some(bot) {
            return Err(ApiError::invalid_argument("Primary Bot cannot be deleted"));
        }
        let mut containers = state
            .groups
            .keys()
            .copied()
            .chain(
                state
                    .boards
                    .values()
                    .filter(|board| board.standalone)
                    .map(|board| board.board),
            )
            .collect::<Vec<_>>();
        containers.sort_unstable();
        containers.dedup();
        containers
    };
    let _groups = context.locks().groups().lock_many(&containers).await;
    let _admit = context.runs().admit(bot).await;
    let _gate = context.runs().gate(bot).await;
    // Viewer registration and its final ScreenOpen take this lock. The
    // per-Bot admit serializes the chains; after it, the gate precedes
    // assignments as documented on `CommandContext::computer_assignments`,
    // so a watch cannot attach between deletion's inspection and its commit.
    let _assignment = context.locks().computer_assignments().await;
    if let Some(mut outcome) =
        replay_owned(context.store(), command_id, &fingerprint, account).await?
    {
        drop(_assignment);
        drop(_gate);
        drop(_admit);
        drop(_groups);
        drop(_decisions);
        drop(_library);
        drop(_management);
        let boards = deleted_bot_boards(&outcome.result);
        let queued = finish_deleted_bot(context, &boards, bot, &outcome.result).await?;
        outcome.queued = queued;
        return Ok(outcome);
    }
    let plan = collect_bot_delete_plan(context, account, bot, notice_reason).await?;
    // Inspect the screen before BotDeleted removes the Bot's Computer. The
    // release and the waits it settles commit with the delete, while a shared
    // Local screen's generation can still advance for the Bots that survive.
    let guards = context
        .screens()
        .lock_controls_for_bot(bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    let ended = context.screens().inspect_for_bot_locked(bot);
    #[cfg(any(test, feature = "test-support"))]
    context.screens().pause_move(bot).await;
    let mut resumed = match &ended.control {
        Some(control) => {
            crate::screens::control_resume_drafts(context.state(), control.computer, bot)
                .map_err(store_error)?
        }
        None => Vec::new(),
    };
    resumed.retain(|draft| !matches!(draft.author, Author::Bot(owner) if owner == bot));
    let mut queued = crate::screens::control::resumed_bots(&resumed);
    let drafts = build_bot_delete_drafts(account.id, bot, &plan, ended.control.as_ref(), resumed)?;
    // The recorded Board set is the deletion's scheduling tail, so a replay
    // repeats exactly the Boards this commit touched.
    let mut result = json!({"bot": bot, "deleted": true, "user": account.id});
    result["boards"] = json!(plan.scheduled_boards);
    // The last Bot on a non-default Hosted Computer leaves it unassigned;
    // the deletion itself commits below, so this is read before the record
    // drops the Bot.
    let (unassigned_computer, release_generation, workspace_cleanup) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let computer = state.bots.get(&bot).map(|view| view.computer);
        let unassigned = computer.filter(|computer| {
            state
                .computers
                .get(computer)
                .is_some_and(|view| view.kind == "hosted" && !view.space)
                && state
                    .bots
                    .values()
                    .all(|other| other.id == bot || other.computer != *computer)
        });
        let release_generation = ended.control.as_ref().map(|control| {
            state
                .screen_generation(control.computer, bot)
                .saturating_add(1)
        });
        // The Bot directory is cleaned after the deletion commits, so its
        // Computer and locked folder name are read before the record drops it.
        let workspace_cleanup = state
            .bots
            .get(&bot)
            .map(|view| (view.computer, view.effective_workspace_dir().into_owned()));
        (unassigned, release_generation, workspace_cleanup)
    };
    if let Some((computer, workspace_dir)) = &workspace_cleanup {
        result["workspace_computer"] = json!(computer);
        result["workspace_dir"] = json!(workspace_dir);
    }
    // A Page the deletion removes must stop serving its public snapshot
    // before the event commits; the sealed token goes with it.
    for page in &plan.deleted_bot_pages {
        if let Some(link) = context
            .store()
            .reader()
            .page_public_link(*page)
            .await
            .map_err(store_error)?
        {
            crate::commands::page::delete_public_link_assets(context, *page, &link.token_hash)
                .await?;
        }
    }
    // A deleted Bot's public template link stops serving before the event
    // commits; the sealed token and snapshot go with it, and the projection
    // clears the row with the deletion.
    if let Some(link) = context
        .store()
        .reader()
        .bot_template_link(bot)
        .await
        .map_err(store_error)?
    {
        crate::commands::bot_template_link::delete_template_link_assets(context, bot, &link)
            .await?;
    }
    // A deleted Bot's 24-hour temporary chat link stops serving before the
    // deletion commits; its blob pointer, sealed secret, and counters go too.
    crate::commands::bot_temp_chat_link::delete_temp_chat_link_assets(
        context.blobs(),
        context.secrets(),
        context.temp_chat(),
        bot,
        context.expiry().clock().now(),
    )
    .await?;
    let appended = append(
        context.store(),
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    // The deletion is committed; container locks are no longer needed, and
    // scheduling below acquires them in the documented order.
    drop(_groups);
    if appended.existing {
        let mut outcome = recorded_outcome(context.store(), command_id).await?;
        drop(guards);
        drop(_assignment);
        drop(_gate);
        drop(_admit);
        drop(_decisions);
        drop(_library);
        drop(_management);
        let boards = deleted_bot_boards(&outcome.result);
        let queued = finish_deleted_bot(context, &boards, bot, &outcome.result).await?;
        outcome.queued = queued;
        return Ok(outcome);
    }
    // Nothing was torn down before the append. A failed delete left the watch
    // and its control intact for a retry; a committed delete now ends both.
    crate::commands::runs::release_ended_executions(context, &appended.events);
    // A deleted Bot cannot be woken for the Chats it left behind: its
    // background queue seats go with it so the Computer releases the place.
    if let Some(worker) = context.worker() {
        worker.clear_deferred_wakes_for_bot(bot);
    }
    let closed = context.screens().close_for_bot_locked(bot);
    for screen in &closed.sessions {
        if let Some(link) = context.links().link(screen.computer) {
            link.notify(neha_computer::HostFrame::ScreenClose {
                session: screen.session.clone(),
            });
        }
    }
    if let Some(control) = &ended.control {
        crate::screens::control::notify_control_moved(
            context.links(),
            context.state(),
            control,
            bot,
            release_generation,
        );
    }
    drop(guards);
    drop(_assignment);
    drop(_gate);
    drop(_admit);
    drop(_decisions);
    drop(_library);
    drop(_management);
    if let Some(computer) = unassigned_computer {
        note_bot_unassigned(context, computer).await;
    }

    // Releasing a claimed Task or clearing an assignee can make a ready Task
    // runnable on a Board that still has an idle claimant. The channel target
    // is cleared whether or not that scheduling pass succeeds.
    queued.extend(finish_deleted_bot(context, &plan.scheduled_boards, bot, &result).await?);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued,
        events: appended.events,
    })
}

/// The read-only plan a Bot deletion commits and its draft assembly input.
pub(super) struct BotDeletePlan {
    pub(super) member_groups: Vec<Id>,
    pub(super) tombstone_groups: Vec<Id>,
    pub(super) deleted_bot_pages: Vec<Id>,
    pub(super) archived_pages: Vec<Id>,
    pub(super) bound_tasks: Vec<(Id, Id, Id, Id)>,
    pub(super) assigned_tasks: Vec<(Id, Id)>,
    pub(super) board_grants: Vec<Id>,
    pub(super) board_claimants: Vec<(Id, Vec<Id>)>,
    pub(super) scheduled_boards: std::collections::BTreeSet<Id>,
    pub(super) run_drafts: Vec<EventDraft>,
    pub(super) notice_drafts: Vec<Vec<EventDraft>>,
}

/// Reads everything a Bot deletion needs while the caller holds its locks.
///
/// This plan only reads the record and Hot state and builds the stopped-Run
/// drafts; it acquires no locks and changes no state. The caller passes it to
/// [`build_bot_delete_drafts`] to assemble the single deletion commit.
async fn collect_bot_delete_plan(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
    notice_reason: Option<&str>,
) -> Result<BotDeletePlan, ApiError> {
    let history_groups = context
        .store()
        .reader()
        .bot_affected_groups(bot)
        .await
        .map_err(store_error)?;
    let (member_groups, tombstone_groups) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let mut affected = state
            .groups
            .iter()
            .filter(|(_, group)| {
                group
                    .members
                    .iter()
                    .any(|member| member.member == neha::record::GroupMemberRef::Bot { id: bot })
            })
            .map(|(group, _)| *group)
            .collect::<Vec<_>>();
        let member_groups = affected.clone();
        affected.extend(
            state
                .boards
                .values()
                .filter(|board| {
                    board.standalone
                        && board.members.iter().any(|grant| {
                            grant.member == neha::record::GroupMemberRef::Bot { id: bot }
                        })
                })
                .map(|board| board.board),
        );
        affected.extend(history_groups);
        affected.sort_unstable();
        affected.dedup();
        affected.retain(|container| {
            neha_record::state::StateAccess::is_threaded_container(&*state, *container)
        });
        (member_groups, affected)
    };
    // Pages owned by the deleting User are removed by the BotDeleted cascade;
    // the others get a read-only PageArchived and keep their public link.
    let reader = context.store().reader();
    let mut deleted_bot_pages = Vec::new();
    let mut archived_pages = Vec::new();
    let mut after = None;
    loop {
        let window = reader
            .pages_by_bot_page(bot, after, neha_record::store::read::READ_BATCH_ROWS)
            .await
            .map_err(store_error)?;
        for page in window.pages {
            if page.owner == account.id {
                if !page.read_only {
                    deleted_bot_pages.push(page.id);
                }
            } else {
                archived_pages.push(page.id);
            }
        }
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    let bound_tasks: Vec<(Id, Id, Id, Id)> = context
        .store()
        .reader()
        .bound_tasks(None, Some(bot))
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| (task.task, task.group, task.thread, task.owner))
        .collect();
    let runs = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs = state
            .runs
            .values()
            .filter(|run| run.bot == bot && run.status.is_active())
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        runs
    };
    let assigned_tasks: Vec<(Id, Id)> = context
        .store()
        .reader()
        .tasks_by_assignee(bot)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| (task.task, task.group))
        .collect();
    // A deleted Bot leaves no standalone Board Grant, claimant entry, or Task
    // assignee behind. The cleanup commits with the deletion, so no scheduler
    // or reader observes the Bot gone while a Board still names it.
    let (board_grants, board_claimants, assigned_tasks, scheduled_boards) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut board_grants = Vec::new();
        let mut board_claimants = Vec::new();
        let mut scheduled_boards = std::collections::BTreeSet::new();
        for board in state.boards.values().filter(|board| board.standalone) {
            if board
                .members
                .iter()
                .any(|grant| grant.member == neha::record::GroupMemberRef::Bot { id: bot })
            {
                board_grants.push(board.board);
                scheduled_boards.insert(board.board);
            }
            if board.claimants.contains(&bot) {
                board_claimants.push((
                    board.board,
                    board
                        .claimants
                        .iter()
                        .copied()
                        .filter(|claimant| *claimant != bot)
                        .collect::<Vec<_>>(),
                ));
                scheduled_boards.insert(board.board);
            }
        }
        for (_, group) in &assigned_tasks {
            if state
                .boards
                .get(group)
                .is_some_and(|board| board.standalone)
            {
                scheduled_boards.insert(*group);
            }
        }
        for (_, group, _, _) in &bound_tasks {
            if state
                .boards
                .get(group)
                .is_some_and(|board| board.standalone)
            {
                scheduled_boards.insert(*group);
            }
        }
        (
            board_grants,
            board_claimants,
            assigned_tasks,
            scheduled_boards,
        )
    };
    let notice_drafts = match notice_reason {
        Some(reason) => {
            let affected_work = crate::commands::member_leave::affected_work_by_others_for_bot(
                context, account.id, bot,
            )?;
            crate::commands::member_leave::affected_work_drafts(
                context,
                &affected_work,
                reason,
                true,
            )?
        }
        None => Vec::new(),
    };
    let mut run_drafts = Vec::new();
    for run in runs {
        run_drafts.extend(stop_end_events(context, &run).await?);
    }
    Ok(BotDeletePlan {
        member_groups,
        tombstone_groups,
        deleted_bot_pages,
        archived_pages,
        bound_tasks,
        assigned_tasks,
        board_grants,
        board_claimants,
        scheduled_boards,
        run_drafts,
        notice_drafts,
    })
}

pub(super) fn build_bot_delete_drafts(
    account: Id,
    bot: Id,
    plan: &BotDeletePlan,
    control: Option<&crate::screens::EndedControl>,
    resumed: Vec<EventDraft>,
) -> Result<Vec<EventDraft>, ApiError> {
    let mut drafts = Vec::new();
    for &(task, _, _, owner) in &plan.bound_tasks {
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account),
            serde_json::to_value(neha::record::TaskStateChanged {
                task,
                state: neha::record::TaskState::Ready,
                run: None,
                bot: None,
                by: owner,
                reason: Some("the Bot that claimed the Task was deleted".to_owned()),
            })
            .map_err(crate::commands::json_error)?,
        ));
    }
    for &(task, _) in &plan.assigned_tasks {
        drafts.push(EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(account),
            serde_json::to_value(neha::record::TaskUpdated {
                task,
                title: None,
                clear_title: None,
                assignee: None,
                clear_assignee: Some(true),
                tags: None,
                needs: None,
            })
            .map_err(json_error)?,
        ));
    }
    drafts.extend(plan.run_drafts.iter().cloned());
    for group in &plan.member_groups {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantRevoked,
            Author::User(account),
            json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
            }),
        ));
    }
    for board in &plan.board_grants {
        drafts.push(EventDraft::new(
            EventKind::BoardGrantRevoked,
            Author::User(account),
            serde_json::to_value(neha::record::BoardGrantRevoked {
                board: *board,
                principal: neha::record::GroupPrincipal::Bot { id: bot },
            })
            .map_err(json_error)?,
        ));
    }
    for (board, claimants) in &plan.board_claimants {
        drafts.push(EventDraft::new(
            EventKind::BoardUpdated,
            Author::User(account),
            serde_json::to_value(neha::record::BoardUpdated {
                board: *board,
                name: None,
                claimants: Some(claimants.clone()),
                tags: None,
                description: None,
                clear_description: false,
            })
            .map_err(json_error)?,
        ));
    }
    for &page in &plan.archived_pages {
        drafts.push(EventDraft::new(
            EventKind::PageArchived,
            Author::User(account),
            serde_json::to_value(PageArchived {
                page,
                bot,
                archived_by: account,
            })
            .map_err(json_error)?,
        ));
    }
    if let Some(control) = control {
        drafts.push(crate::screens::control::control_released_draft(
            control, bot,
        ));
    }
    drafts.extend(resumed);
    drafts.push(EventDraft::new(
        EventKind::BotDeleted,
        Author::User(account),
        json!({"bot": bot, "deleted_by": account, "groups": plan.tombstone_groups}),
    ));
    for notice in &plan.notice_drafts {
        drafts.extend(notice.iter().cloned());
    }
    Ok(drafts)
}

/// Schedules every Board a Bot deletion left with work that may now run.
async fn schedule_deleted_bot_boards(
    context: &CommandContext<'_>,
    boards: &std::collections::BTreeSet<Id>,
) -> Result<Vec<Id>, ApiError> {
    let mut queued = Vec::new();
    for board in boards {
        queued.extend(
            crate::commands::schedule_container(
                context.store(),
                context.state(),
                context.locks().groups(),
                context.runs(),
                *board,
                context.config().limits.max_concurrent_runs_per_bot,
            )
            .await?,
        );
    }
    Ok(queued)
}

/// Repeats the work a committed Bot deletion does outside its transaction.
///
/// The Boards are the ones the commit recorded, so a replay schedules the same
/// set the first attempt did. The channel target cleanup runs whether or not
/// that scheduling succeeds: a removed Bot must never stay an explicit target,
/// while its connection keeps following the User's Primary Bot.
async fn finish_deleted_bot(
    context: &CommandContext<'_>,
    boards: &std::collections::BTreeSet<Id>,
    bot: Id,
    result: &serde_json::Value,
) -> Result<Vec<Id>, ApiError> {
    let queued = schedule_deleted_bot_boards(context, boards).await;
    if let Err(error) = clear_deleted_channel_target(context, bot).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.target_revoke_failed",
            error = %error,
            "a deleted Bot's channel connection could not be revoked"
        );
    }
    // Every background process of the Bot ends with it. The channel frame
    // reaches a connected Computer before its rows disappear; a disconnected
    // one gets the frame on its next reconnect only if the row survived, so
    // the rows are deleted here either way.
    if let Some(cleanup) = background_cleanup(context) {
        cleanup.bot(bot).await;
    }
    context.runs().retire_bot(bot).await;
    // A deleted Bot's folder is removed only when it is empty; a non-empty
    // folder keeps every file and a replay ignores the missing directory.
    if let Some((computer, workspace_dir)) = deleted_bot_workspace(result) {
        remove_deleted_bot_workspace(context, computer, &workspace_dir);
    }
    queued
}

/// The Computer and folder a recorded Bot deletion left to clean up, when the
/// deletion recorded them.
fn deleted_bot_workspace(result: &serde_json::Value) -> Option<(Id, String)> {
    let computer = serde_json::from_value(result.get("workspace_computer")?.clone()).ok()?;
    let workspace_dir = result.get("workspace_dir")?.as_str()?.to_owned();
    Some((computer, workspace_dir))
}

/// Best-effort empty-folder cleanup after one Bot deletion commits.
///
/// A process-local Hosted Computer's folder is removed directly with a
/// non-recursive `remove_dir`; a Local, SSH, or worker-backed Computer gets
/// a `RemoveEmptyBotDir` notice, and its own daemon applies the same path
/// fence. A missing or non-empty folder is left alone.
fn remove_deleted_bot_workspace(context: &CommandContext<'_>, computer: Id, workspace_dir: &str) {
    if !neha::folder::is_safe_bot_folder_name(workspace_dir) {
        return;
    }
    let kind = context
        .state()
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).map(|view| view.kind.clone()));
    match kind.as_deref() {
        Some("hosted") if !context.hosted().is_worker() => {
            if let Some(local) = context.local_hosted() {
                neha_computer::local::remove_empty_bot_dir(
                    &local.workspace_dir(computer),
                    workspace_dir,
                );
            }
        }
        Some(_) => {
            context
                .links()
                .remove_empty_bot_dir(computer, workspace_dir);
        }
        None => {
            // The Computer row can already be gone; try the live channel first
            // and the process-local sandbox when none answers.
            if !context
                .links()
                .remove_empty_bot_dir(computer, workspace_dir)
                && let Some(local) = context.local_hosted()
            {
                neha_computer::local::remove_empty_bot_dir(
                    &local.workspace_dir(computer),
                    workspace_dir,
                );
            }
        }
    }
}

/// The Boards one recorded Bot deletion scheduled.
///
/// A commit from before the Board set was recorded names none: only the
/// channel target cleanup repeats for it.
fn deleted_bot_boards(result: &serde_json::Value) -> std::collections::BTreeSet<Id> {
    result
        .get("boards")
        .and_then(serde_json::Value::as_array)
        .map(|boards| {
            boards
                .iter()
                .filter_map(|board| serde_json::from_value(board.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Clears every explicit channel target that names one deleted Bot.
///
/// The connection and its sealed token stay: the connection follows the User's
/// Primary Bot again. Deleting the Primary Bot itself needs no per-row write,
/// because following resolves the current Primary Bot slot.
async fn clear_deleted_channel_target(
    context: &CommandContext<'_>,
    bot: Id,
) -> Result<(), neha_record_sql::store::StoreError> {
    if let Some(channels) = context.channels() {
        return channels.clear_deleted_target(bot).await;
    }
    let store = context.store().record();
    for row in store.channel_connections().await? {
        if row.target_bot_id != Some(bot) {
            continue;
        }
        store
            .update_channel_settings(row.id, Some(None), None)
            .await?;
    }
    Ok(())
}

impl neha_bot::process_events::BoardTaskSettler for CommandContext<'_> {
    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> futures_util::future::BoxFuture<'a, Result<(), String>> {
        if let Some(deps) = self.run_wake() {
            let deps = std::sync::Arc::clone(deps);
            return Box::pin(async move {
                let completed = crate::board::settle_thread_tasks(&deps.plane.store, chat, thread)
                    .await
                    .map_err(|error| error.to_string())?;
                if completed {
                    tokio::spawn(crate::commands::command_root(async move {
                        if deps.plane.is_closed() {
                            return;
                        }
                        if let Ok(bots) = deps.plane.host.schedule_container(chat).await {
                            for bot in bots {
                                deps.plane.runs.enqueue_deps(&deps, bot);
                            }
                        }
                    }));
                }
                Ok(())
            });
        }
        neha_bot::ports::BotHost::settle_thread_tasks(self.bot_host(), chat, thread)
    }
}

/// Builds the background-process cleanup handles one command context owns.
///
/// A command handler is Tier 3, so it may name both the command context and
/// `neha-bot`'s process-event layer; this helper keeps the wiring in one
/// place for every cascade entry.
pub(crate) fn background_cleanup<'a>(
    context: &'a CommandContext<'a>,
) -> Option<neha_bot::process_events::Cleanup<'a>> {
    let sessions = std::sync::Arc::clone(context.processes());
    Some(
        neha_bot::process_events::Cleanup::from_parts(
            context.store().backend(),
            context.secrets(),
            context.links(),
            sessions,
        )
        .with_settler(context),
    )
}
