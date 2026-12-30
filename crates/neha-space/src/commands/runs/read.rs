//! Paginated, read-only views of a Run's recorded work.

use std::collections::{BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::model::WebActivityRecord;
use neha::seq::Seq;
use neha::surface::{
    ActionDetail, RunCreatedBot, RunItemDetail, RunItemDetailResult, RunItemTarget, RunList,
    RunListItem, RunListResult, RunSummary, RunTrace, RunTraceResult, StepReasoningDetail,
    TraceAction, TraceDirection, TraceReasoning, TraceStep, TraceText,
};
use neha_loop::tools;

use crate::commands::ensure_result_size;
use crate::computer_link::ComputerLinks;
use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{ActionView, MessageView, RunStatus, RunView, State, StateAccess};
use neha_record_sql::store::read::{RunListQuery, RunSnapshot, RunSnapshotBatch};
use neha_record_sql::store::{ReasoningSummary, StoredReasoning, StoredRunMetadata};

use super::choose_run;
use super::summary;
use crate::commands::{Outcome, RunsEnv, json_error, read as read_command_state, store_error};

const DEFAULT_PAGE: usize = 20;
const MAX_LIST_PAGE: usize = 50;
const MAX_TRACE_PAGE: usize = 30;
const MAX_TRACE_ACTIONS: usize = 200;
const MAX_SUBAGENTS: usize = 20;
const INLINE_FIELD_BYTES: usize = 2048;
const INLINE_PAGE_BYTES: usize = 128 * 1024;
/// The serialized size a trace page stays under, leaving room for the frame.
const PAGE_TARGET_BYTES: usize = 900 * 1024;
const TRACE_ERROR_BYTES: usize = 512;
/// The calls one reply's folded line carries. A longer Run still counts every
/// call in `action_count`; this bounds the list a Message read returns.
const MAX_SUMMARY_ACTIONS: usize = 24;

/// A Run resolved from one SQL snapshot. Terminal bodies always come from the
/// projection; only active execution state is overlaid from Hot memory.
#[derive(Clone)]
pub(super) enum ResolvedRun {
    Hot(RunView),
    Projected(RunSnapshot),
}

impl ResolvedRun {
    pub(super) fn run(&self) -> &RunView {
        match self {
            Self::Hot(run) => run,
            Self::Projected(snapshot) => &snapshot.run,
        }
    }

    pub(super) fn metadata(&self) -> Option<&StoredRunMetadata> {
        match self {
            Self::Hot(_) => None,
            Self::Projected(snapshot) => snapshot.metadata.as_ref(),
        }
    }

    fn has_reasoning(&self) -> bool {
        match self {
            Self::Hot(run) => has_reasoning(run),
            Self::Projected(snapshot) => snapshot.has_reasoning || has_reasoning(&snapshot.run),
        }
    }

    fn action_count(&self) -> u32 {
        match self {
            Self::Hot(run) => action_count(run),
            // A one-Run detail snapshot carries the full actions instead of
            // the digest the list and summary reads load.
            Self::Projected(snapshot) => {
                let count = if snapshot.action_tools.is_empty() {
                    snapshot
                        .run
                        .actions
                        .iter()
                        .filter(|action| visible(action))
                        .count()
                } else {
                    snapshot
                        .action_tools
                        .iter()
                        .filter(|action| summary::visible_tool(&action.tool, action.server))
                        .count()
                };
                u32::try_from(count).unwrap_or(u32::MAX)
            }
        }
    }
}

/// Lists the Runs the caller acts for, newest first.
pub(crate) async fn run_list(
    context: &RunsEnv<'_>,
    account: &Account,
    arguments: RunList,
) -> Result<Outcome, ApiError> {
    let limit = page_limit(arguments.limit, MAX_LIST_PAGE)?;
    let requested_bot = arguments.bot;
    let projected_thread = match arguments.thread {
        Some(thread) => context
            .core
            .store
            .reader()
            .thread(None, thread)
            .await
            .map_err(store_error)?,
        None => None,
    };
    let (query, active) = read_state(context.core.state, |state| {
        list_plan(
            state,
            account.id,
            arguments,
            limit,
            projected_thread.as_ref(),
        )
    })?;
    let batch = context
        .core
        .store
        .reader()
        .run_page(query)
        .await
        .map_err(store_error)?;
    let mut resolved = read_state(context.core.state, |state| {
        Ok(resolve_batch(state, account.id, batch, &active))
    })?;
    let active_ids = resolved
        .iter()
        .filter_map(|run| match run {
            ResolvedRun::Hot(run) => Some(run.id),
            ResolvedRun::Projected(_) => None,
        })
        .collect::<Vec<_>>();
    let metadata = context
        .core
        .store
        .run_metadata(&active_ids)
        .await
        .map_err(store_error)?;
    resolved.retain(|run| ensure_resolved_readable(context.core.state, account.id, run).is_ok());
    resolved.sort_by(|left, right| {
        std::cmp::Reverse(cursor(left.run())).cmp(&std::cmp::Reverse(cursor(right.run())))
    });
    let has_more = resolved.len() > limit;
    resolved.truncate(limit);
    let next_cursor =
        (has_more && !resolved.is_empty()).then(|| cursor(resolved[resolved.len() - 1].run()));
    let run_ids: Vec<Id> = resolved.iter().map(|run| run.run().id).collect();
    let run_costs = context
        .core
        .store
        .usage()
        .run_costs(run_ids)
        .await
        .unwrap_or_default();
    let mut result = RunListResult {
        runs: resolved
            .into_iter()
            .map(|run| {
                let metadata = match &run {
                    ResolvedRun::Hot(run) => metadata.get(&run.id),
                    ResolvedRun::Projected(_) => run.metadata(),
                };
                let costs = run_costs.get(&run.run().id).copied();
                run_list_item(
                    run.run(),
                    metadata,
                    costs,
                    run.action_count(),
                    run.has_reasoning(),
                )
            })
            .collect(),
        next_cursor,
        concurrency: None,
    };
    if let Some(bot) = requested_bot {
        result.concurrency = Some(read_state(context.core.state, |state| {
            let effective_limit = neha_bot::concurrency::effective_limits(
                state,
                &context.core.config.limits,
                &context.core.config.ceilings,
            )
            .max_concurrent_runs_per_bot;
            Ok(bot_concurrency(state, account, bot, effective_limit))
        })?);
    }
    let outcome = read_command_state(context.core.state, |_| {
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run list exceeds one frame")?;
    Ok(outcome)
}

/// Reads one page of a Run's steps and external tool calls.
pub(crate) async fn run_trace(
    context: &RunsEnv<'_>,
    account: &Account,
    arguments: RunTrace,
) -> Result<Outcome, ApiError> {
    let root = resolve_run(context, account, arguments.run).await?;
    let children_batch = context
        .core
        .store
        .reader()
        .run_children(arguments.run, account.id, root.run().chat, MAX_SUBAGENTS)
        .await
        .map_err(store_error)?;
    let children = read_state(context.core.state, |state| {
        Ok(resolve_batch(state, account.id, children_batch, &[]))
    })?;
    let mut active_ids = children
        .iter()
        .filter_map(|child| match child {
            ResolvedRun::Hot(run) => Some(run.id),
            ResolvedRun::Projected(_) => None,
        })
        .collect::<Vec<_>>();
    if matches!(&root, ResolvedRun::Hot(_)) {
        active_ids.push(arguments.run);
    }
    let active_metadata = context
        .core
        .store
        .run_metadata(&active_ids)
        .await
        .map_err(store_error)?;
    let mut cost_ids: Vec<Id> = children.iter().map(|child| child.run().id).collect();
    cost_ids.push(root.run().id);
    let run_costs = context
        .core
        .store
        .usage()
        .run_costs(cost_ids)
        .await
        .unwrap_or_default();
    let (position, busy_elsewhere) = super::queue_state(context, root.run()).await?;
    let mut plan = trace_plan(
        &root,
        &children,
        &active_metadata,
        &run_costs,
        position,
        busy_elsewhere,
        arguments,
    )?;
    let summaries = context
        .core
        .store
        .reasoning_summaries(plan.run.id, &plan.all_steps)
        .await
        .map_err(store_error)?;
    ensure_resolved_readable(context.core.state, account.id, &root)?;
    plan.select_displayable_page(&summaries)?;
    let page_set: HashSet<u32> = plan.page_steps.iter().copied().collect();
    let small_steps = summaries
        .values()
        .filter(|summary| {
            page_set.contains(&summary.step)
                && summary.provided
                && summary.text_bytes <= INLINE_FIELD_BYTES as u64
        })
        .map(|summary| summary.step)
        .collect::<Vec<_>>();
    let reasoning_text = context
        .core
        .store
        .reasoning_texts(plan.run.id, &small_steps)
        .await
        .map_err(store_error)?;
    ensure_resolved_readable(context.core.state, account.id, &root)?;
    let outcome = read_command_state(context.core.state, |state| {
        let result = trace(
            state,
            account.id,
            &plan,
            &summaries,
            &reasoning_text,
            context.computers.links,
        )?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run trace exceeds one frame")?;
    Ok(outcome)
}

/// Reads one action or one step's complete stored reasoning.
pub(crate) async fn run_item_detail(
    context: &RunsEnv<'_>,
    account: &Account,
    arguments: RunItemDetail,
) -> Result<Outcome, ApiError> {
    let resolved = resolve_run(context, account, arguments.run).await?;
    let run = resolved.run();
    match &arguments.target {
        RunItemTarget::Step { step } => {
            if !run.steps.iter().any(|recorded| recorded.index == *step) {
                return Err(ApiError::not_found("no such step"));
            }
        }
        RunItemTarget::Action { action } => {
            if !run.actions.iter().any(|recorded| recorded.id == *action) {
                return Err(ApiError::not_found("no such action"));
            }
        }
    }
    let stored = match &arguments.target {
        RunItemTarget::Step { step } => {
            let stored = context
                .core
                .store
                .reasoning(arguments.run, *step)
                .await
                .map_err(store_error)?;
            ensure_resolved_readable(context.core.state, account.id, &resolved)?;
            stored
        }
        RunItemTarget::Action { .. } => None,
    };
    let outcome = read_command_state(context.core.state, |_| {
        let result = item_detail(run, arguments, stored.as_ref())?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run item exceeds one frame")?;
    Ok(outcome)
}

/// Adds the optional Run entry to Bot replies the caller may inspect.
pub(crate) async fn fill_run_summaries(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    account: Id,
    links: &ComputerLinks,
    messages: &mut [MessageView],
) -> Result<(), ApiError> {
    let ids = summary_run_ids(messages);
    let batch = store
        .reader()
        .runs_by_ids(&ids)
        .await
        .map_err(store_error)?;
    let resolved = read_state(state, |state| {
        let fallback = ids
            .iter()
            .filter_map(|id| state.runs.get(id))
            .filter(|run| active_at_watermark(run, batch.watermark))
            .cloned()
            .collect::<Vec<_>>();
        Ok(resolve_batch(state, account, batch, &fallback))
    })?;
    let hot_ids = resolved
        .iter()
        .filter_map(|run| match run {
            ResolvedRun::Hot(run) => Some(run.id),
            ResolvedRun::Projected(_) => None,
        })
        .collect::<Vec<_>>();
    let metadata = store.run_metadata(&hot_ids).await.map_err(store_error)?;
    let by_id = resolved
        .into_iter()
        .filter(|run| ensure_resolved_readable(state, account, run).is_ok())
        .map(|run| (run.run().id, run))
        .collect::<HashMap<_, _>>();
    // One Run shows its entry once: on its reply when the Run produced one, or
    // on its last Bot Message in the slice when the Run has no reply. When a
    // Run has a reply that sits on another page, intermediate Card/File
    // Messages on this page must not repeat the summary.
    let mut entries: HashMap<Id, Option<usize>> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if matches!(message.author, neha::record::Author::Bot(_))
            && let Some(run) = message.run
        {
            entries.insert(run, Some(index));
        }
    }
    for (run, index) in entries.iter_mut() {
        let Some(reply) = by_id.get(run).and_then(|run| run.run().reply) else {
            continue;
        };
        *index = messages
            .iter()
            .position(|message| message.id == reply && message.run == Some(*run));
    }
    for (index, message) in messages.iter_mut().enumerate() {
        message.run_summary = None;
        if !matches!(message.author, neha::record::Author::Bot(_)) {
            continue;
        }
        let Some(run) = message.run.and_then(|run| by_id.get(&run)) else {
            continue;
        };
        if entries.get(&run.run().id).copied().flatten() != Some(index) {
            continue;
        }
        let action_count = run.action_count();
        let has_reasoning = run.has_reasoning()
            || metadata
                .get(&run.run().id)
                .is_some_and(|metadata| metadata.has_reasoning);
        let (actions, action_counts, failed_count) =
            read_state(state, |state| Ok(summary_actions(state, run, links)))?;
        let duration_ms = (!actions.is_empty())
            .then(|| run_duration_ms(run.run()))
            .flatten();
        message.run_summary = Some(RunSummary {
            run: run.run().id,
            action_count,
            has_reasoning,
            has_details: action_count > 0 || has_reasoning,
            actions,
            action_counts,
            created_bots: created_bots(state, run, message.id)?,
            duration_ms,
            failed_count,
        });
    }
    Ok(())
}

// Only terminal Runs come from the projection. Attach results to the actual
// reply, never to a File on an earlier page of the same Run. Unlike the tool
// trace this is a navigation target, so recheck access at read time.
fn created_bots(
    state: neha_record::state::StateRef<'_>,
    run: &ResolvedRun,
    message: Id,
) -> Result<Vec<RunCreatedBot>, ApiError> {
    let ResolvedRun::Projected(snapshot) = run else {
        return Ok(Vec::new());
    };
    if snapshot.run.reply != Some(message) {
        return Ok(Vec::new());
    }
    let mut created = Vec::<RunCreatedBot>::new();
    for action in &snapshot.action_tools {
        if let Some(bot) = action.created_bot {
            created.push(RunCreatedBot {
                bot,
                instructions_failed: false,
            });
        }
        if let Some(target) = action.instructions_bot
            && let Some(entry) = created.iter_mut().find(|entry| entry.bot == target)
        {
            entry.instructions_failed = action.status != neha::record::ActionStatus::Succeeded;
        }
    }
    if !created.is_empty() {
        read_state(state, |state| {
            created.retain(|entry| state.can_use_bot(entry.bot, snapshot.run.acting).is_some());
            Ok(())
        })?;
    }
    Ok(created)
}

/// A completed Bot reply's calls: a bounded sample, their full counts, and how
/// many failed or timed out.
///
/// A Run still working, a stopped Run, and a Run that made no visible call
/// carry none: the folded line is about work that ended, and a stopped Run
/// leaves no reply to stand under. The counts cover every call, so a long Run
/// still says how many times it used a tool (and how many failed) even though
/// the sample is short.
fn summary_actions(
    state: &State,
    run: &ResolvedRun,
    links: &ComputerLinks,
) -> (
    Vec<neha::surface::RunSummaryAction>,
    Vec<neha::surface::RunSummaryActionCount>,
    Option<u32>,
) {
    if !matches!(
        run.run().status,
        neha::record::RunStatus::Succeeded | neha::record::RunStatus::Failed
    ) {
        return (Vec::new(), Vec::new(), None);
    }
    let view = run.run();
    let home = view
        .computer
        .or_else(|| state.bots.get(&view.bot).map(|bot| bot.computer));
    let app = summary::AppSummaryContext {
        links,
        bot: view.bot,
        home,
    };
    let calls: Vec<neha::surface::RunSummaryAction> = match run {
        ResolvedRun::Hot(run) => {
            let process_labels = summary::ProcessLabels::from_actions(&run.actions);
            run.actions
                .iter()
                .filter(|action| visible(action))
                .map(|action| {
                    let charms = summary::for_action(state, action, &process_labels, Some(&app));
                    neha::surface::RunSummaryAction {
                        tool: action.tool.clone(),
                        server: action.server,
                        path: action_path(action),
                        status: Some(action.status),
                        summary: charms.summary,
                        result_hint: charms.result_hint,
                        error: summary_error(action.error.as_deref()),
                    }
                })
                .collect()
        }
        ResolvedRun::Projected(snapshot) => {
            let process_labels = summary::ProcessLabels::from_snapshots(&snapshot.action_tools);
            snapshot
                .action_tools
                .iter()
                .filter(|action| summary::visible_tool(&action.tool, action.server))
                .map(|action| {
                    let charms = summary::for_snapshot(state, action, &process_labels, Some(&app));
                    neha::surface::RunSummaryAction {
                        tool: action.tool.clone(),
                        server: action.server,
                        path: action.path.clone(),
                        status: Some(action.status),
                        summary: charms.summary,
                        result_hint: charms.result_hint,
                        error: summary_error(action.error.as_deref()),
                    }
                })
                .collect()
        }
    };
    let failed = calls
        .iter()
        .filter(|call| {
            matches!(
                call.status,
                Some(neha::record::ActionStatus::Failed | neha::record::ActionStatus::TimedOut)
            )
        })
        .count();
    let failed_count = u32::try_from(failed).ok().filter(|count| *count > 0);
    let mut counts: Vec<neha::surface::RunSummaryActionCount> = Vec::new();
    for call in &calls {
        if let Some(group) = counts.iter_mut().find(|group| {
            group.tool == call.tool && group.server == call.server && group.path == call.path
        }) {
            group.count += 1;
            continue;
        }
        counts.push(neha::surface::RunSummaryActionCount {
            tool: call.tool.clone(),
            server: call.server,
            path: call.path.clone(),
            count: 1,
        });
    }
    (
        calls.into_iter().take(MAX_SUMMARY_ACTIONS).collect(),
        counts,
        failed_count,
    )
}

/// Concise one-line error for a failed action on the folded summary line.
fn summary_error(error: Option<&str>) -> Option<String> {
    let error = error.map(str::trim).unwrap_or_default();
    (!error.is_empty()).then(|| summary::clipped(&summary::one_line(error), 140))
}

/// The path a file tool named, as the folded line shows its last name.
fn action_path(action: &ActionView) -> Option<String> {
    if action.server.is_some()
        || !matches!(
            action.tool.as_str(),
            tools::READ_FILE | tools::WRITE_FILE | tools::EDIT_FILE | tools::LIST_FILES
        )
    {
        return None;
    }
    action
        .arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
}

fn summary_run_ids(messages: &[MessageView]) -> Vec<Id> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for message in messages {
        if !matches!(message.author, neha::record::Author::Bot(_)) {
            continue;
        }
        if let Some(run) = message.run
            && seen.insert(run)
        {
            ids.push(run);
        }
    }
    ids
}

fn page_limit(limit: Option<u32>, maximum: usize) -> Result<usize, ApiError> {
    match limit.unwrap_or(DEFAULT_PAGE as u32) {
        0 => Err(ApiError::invalid_argument(
            "limit must be greater than zero",
        )),
        limit if limit as usize > maximum => Err(ApiError::invalid_argument(format!(
            "limit must be at most {maximum}"
        ))),
        limit => Ok(limit as usize),
    }
}

fn read_state<T>(
    state: neha_record::state::StateRef<'_>,
    read: impl FnOnce(&State) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    read(&state)
}

fn active(run: &RunView) -> bool {
    run.status.is_active()
}

fn active_at_watermark(run: &RunView, watermark: Seq) -> bool {
    active(run) && run.seq <= watermark && run.started.unwrap_or(run.seq) <= watermark
}

fn conversation_readable(state: &State, conversation: Id, account: Id) -> bool {
    // Evicted Runs follow their original container's current visibility.
    state.reads_container(conversation, account)
}

fn ensure_projected_readable(state: &State, account: Id, run: &RunView) -> Result<(), ApiError> {
    let refused = || ApiError::not_found("no such run");
    if run.acting != account || !conversation_readable(state, run.chat, account) {
        return Err(refused());
    }
    Ok(())
}

fn ensure_resolved_readable(
    state: neha_record::state::StateRef<'_>,
    account: Id,
    run: &ResolvedRun,
) -> Result<(), ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    ensure_projected_readable(&state, account, run.run())
}

pub(super) async fn resolve_run(
    context: &RunsEnv<'_>,
    account: &Account,
    run: Id,
) -> Result<ResolvedRun, ApiError> {
    let mut snapshot = context
        .core
        .store
        .reader()
        .run_snapshot(run)
        .await
        .map_err(store_error)?;
    let reread = read_state(context.core.state, |state| {
        Ok(!state.runs.contains_key(&run)
            && snapshot.as_ref().is_some_and(|snap| active(&snap.run)))
    })?;
    if reread {
        snapshot = context
            .core
            .store
            .reader()
            .run_snapshot(run)
            .await
            .map_err(store_error)?;
    }
    read_state(context.core.state, |state| {
        let hot = state.runs.get(&run);
        let selected = choose_run(snapshot.as_ref().map(|snapshot| &snapshot.run), hot)
            .ok_or_else(|| ApiError::not_found("no such run"))?;
        ensure_projected_readable(state, account.id, selected)?;
        if hot.is_some_and(|hot| std::ptr::eq(selected, hot)) {
            return Ok(ResolvedRun::Hot(selected.clone()));
        }
        Ok(ResolvedRun::Projected(
            snapshot.expect("the SQL branch carries a snapshot"),
        ))
    })
}

fn resolve_batch(
    state: &State,
    account: Id,
    batch: RunSnapshotBatch,
    fallback: &[RunView],
) -> Vec<ResolvedRun> {
    let mut resolved = HashMap::new();
    for snapshot in &batch.runs {
        if !active(&snapshot.run)
            && ensure_projected_readable(state, account, &snapshot.run).is_ok()
        {
            resolved.insert(snapshot.run.id, ResolvedRun::Projected(snapshot.clone()));
        }
    }
    for snapshot in &batch.runs {
        if active(&snapshot.run)
            && let Some(hot) = state
                .runs
                .get(&snapshot.run.id)
                .filter(|hot| active_at_watermark(hot, batch.watermark))
            && ensure_projected_readable(state, account, hot).is_ok()
        {
            resolved
                .entry(hot.id)
                .or_insert_with(|| ResolvedRun::Hot(hot.clone()));
        }
    }
    for hot in fallback {
        if active_at_watermark(hot, batch.watermark)
            && ensure_projected_readable(state, account, hot).is_ok()
        {
            resolved
                .entry(hot.id)
                .or_insert_with(|| ResolvedRun::Hot(hot.clone()));
        }
    }
    resolved.into_values().collect()
}

fn list_plan(
    state: &State,
    account: Id,
    arguments: RunList,
    limit: usize,
    projected_thread: Option<&neha_record::state::ThreadView>,
) -> Result<(RunListQuery, Vec<RunView>), ApiError> {
    if [arguments.bot, arguments.chat, arguments.thread]
        .iter()
        .flatten()
        .count()
        > 1
    {
        return Err(ApiError::invalid_argument(
            "bot, chat, and thread are mutually exclusive",
        ));
    }
    if let Some(chat) = arguments.chat
        && !conversation_readable(state, chat, account)
    {
        return Err(ApiError::not_found("no such Conversation"));
    }
    if let Some(bot) = arguments.bot
        && state.can_use_bot(bot, account).is_none()
    {
        return Err(ApiError::not_found("no such Bot"));
    }
    let thread_group = if let Some(thread) = arguments.thread {
        let group = projected_thread
            .map(|view| view.chat)
            .filter(|group| {
                state.is_threaded_container(*group) && state.reads_container(*group, account)
            })
            .ok_or_else(|| ApiError::not_found("no such Thread"))?;
        Some((group, thread))
    } else {
        None
    };
    let mut chats = state
        .chats
        .values()
        .filter(|chat| chat.owner == account)
        .map(|chat| chat.id)
        .collect::<Vec<_>>();
    chats.extend(
        state
            .groups
            .keys()
            .copied()
            .filter(|group| state.reads_group(*group, account).is_some()),
    );
    // A Board is a separate Run scope even when attached to a Group.
    chats.extend(
        state
            .boards
            .keys()
            .copied()
            .filter(|board| state.reads_board(*board, account).is_some()),
    );
    let active = state
        .runs
        .values()
        .filter(|run| {
            run.acting == account
                && conversation_readable(state, run.chat, account)
                && run.subagent.is_none()
                && arguments.bot.is_none_or(|bot| run.bot == bot)
                && arguments.chat.is_none_or(|chat| run.chat == chat)
                && thread_group.is_none_or(|(group, thread)| {
                    run.chat == group && state.run_thread_id(run) == Some(thread)
                })
        })
        .filter(|run| {
            arguments
                .before_seq
                .is_none_or(|before| cursor(run) < before)
        })
        .cloned()
        .collect();
    Ok((
        RunListQuery {
            acting: account,
            chats,
            bot: arguments.bot,
            chat: arguments.chat,
            thread: arguments.thread,
            before_seq: arguments.before_seq,
            terminal_limit: limit + 1,
        },
        active,
    ))
}

/// Counts one Bot's main Run occupancy. A Space administrator or the Bot's
/// owner sees every Conversation; any other viewer counts only Conversations
/// the Space already lets them read, so the numbers never reveal another
/// Member's private Chats.
fn bot_concurrency(
    state: &State,
    account: &Account,
    bot: Id,
    effective_limit: u32,
) -> neha::surface::BotConcurrency {
    let sees_every_conversation = account.is_admin
        || account.administers()
        || state
            .bots
            .get(&bot)
            .is_some_and(|view| view.owner == account.id);
    let mut active_main = 0_u32;
    let mut queued_main = 0_u32;
    for run in state.runs.values() {
        if run.bot != bot || run.subagent.is_some() {
            continue;
        }
        if !sees_every_conversation && !state.reads_container(run.chat, account.id) {
            continue;
        }
        match run.status {
            RunStatus::Running => active_main = active_main.saturating_add(1),
            RunStatus::Queued => queued_main = queued_main.saturating_add(1),
            _ => {}
        }
    }
    neha::surface::BotConcurrency {
        active_main,
        queued_main,
        effective_limit,
    }
}

fn visible(action: &ActionView) -> bool {
    summary::visible_tool(&action.tool, action.server)
}

fn action_count(run: &RunView) -> u32 {
    u32::try_from(run.actions.iter().filter(|action| visible(action)).count()).unwrap_or(u32::MAX)
}

fn has_reasoning(run: &RunView) -> bool {
    run.usage.is_some_and(|usage| usage.reasoning > 0)
}

fn cursor(run: &RunView) -> Seq {
    run.started.unwrap_or(run.seq)
}

fn run_duration_ms(run: &RunView) -> Option<u64> {
    run.started_at
        .zip(run.finished_at)
        .and_then(|(started, finished)| {
            let elapsed = finished
                .as_microseconds()
                .checked_sub(started.as_microseconds())?;
            u64::try_from(elapsed / 1000).ok()
        })
}

fn run_list_item(
    run: &RunView,
    metadata: Option<&StoredRunMetadata>,
    costs: Option<neha_record::billing::RunCostTotals>,
    actions: u32,
    stored_reasoning: bool,
) -> RunListItem {
    let duration_ms = run_duration_ms(run);
    let usage = run.usage.unwrap_or_default();
    let has_reasoning = has_reasoning(run)
        || stored_reasoning
        || metadata.is_some_and(|metadata| metadata.has_reasoning);
    RunListItem {
        run: run.id,
        chat: run.chat,
        bot: run.bot,
        message: run.message,
        reply: run.reply,
        title: run.subagent_title.clone(),
        origin: run.origin,
        status: run.status,
        started_at: run.started_at,
        finished_at: run.finished_at,
        duration_ms,
        model: metadata.map(|metadata| metadata.model_name.clone()),
        thinking: metadata.and_then(|metadata| metadata.thinking_level),
        action_count: actions,
        has_reasoning,
        has_details: actions > 0 || has_reasoning,
        total_tokens: usage.budgeted(),
        cost_micro_usd: costs.map(|c| c.cost_micro_usd),
        unpriced_calls: costs.map(|c| c.unpriced_calls).filter(|n| *n > 0),
        provider_scope: costs.and_then(|c| c.provider_scope),
        error: run
            .error
            .as_deref()
            .map(|error| summary::clipped(error, 200)),
    }
}

/// The State-owned page boundaries read before any Store I/O.
struct TracePlan {
    arguments: RunTrace,
    run: RunView,
    header: RunListItem,
    subagents: Vec<RunListItem>,
    all_steps: Vec<u32>,
    displayable_count: usize,
    page_steps: Vec<u32>,
    start: usize,
    end: usize,
    position: Option<u32>,
    busy_elsewhere: Option<bool>,
}

impl TracePlan {
    /// Filters `all_steps` to the steps that have something visible to show,
    /// then slices the requested page and cursors against those steps so a
    /// trace page never comes back empty while claiming earlier/later pages
    /// remain.
    fn select_displayable_page(
        &mut self,
        summaries: &HashMap<u32, ReasoningSummary>,
    ) -> Result<(), ApiError> {
        let limit = page_limit(self.arguments.limit, MAX_TRACE_PAGE)?;
        let direction = self.arguments.direction.unwrap_or(TraceDirection::Forward);
        let include_internal = self.arguments.include_internal;
        let visible_action_steps: HashSet<u32> = self
            .run
            .actions
            .iter()
            .filter(|action| include_internal || visible(action))
            .map(|action| action.step)
            .collect();
        let rich_steps: HashSet<u32> = self
            .run
            .steps
            .iter()
            .filter(|recorded| {
                recorded.usage.is_some_and(|usage| usage.reasoning > 0)
                    || !recorded.web_activities.is_empty()
            })
            .map(|recorded| recorded.index)
            .collect();
        let displayable: Vec<u32> = self
            .all_steps
            .iter()
            .copied()
            .filter(|step| {
                visible_action_steps.contains(step)
                    || rich_steps.contains(step)
                    || summaries.contains_key(step)
            })
            .collect();
        let (start, end) = page_bounds(
            &displayable,
            limit,
            self.arguments.step_cursor,
            Some(direction),
        );
        self.displayable_count = displayable.len();
        self.page_steps = displayable[start..end].to_vec();
        self.start = start;
        self.end = end;
        Ok(())
    }
}

fn trace_plan(
    root: &ResolvedRun,
    children: &[ResolvedRun],
    active_metadata: &HashMap<Id, StoredRunMetadata>,
    run_costs: &HashMap<Id, neha_record::billing::RunCostTotals>,
    position: Option<u32>,
    busy_elsewhere: Option<bool>,
    arguments: RunTrace,
) -> Result<TracePlan, ApiError> {
    let run = root.run();
    let all_steps = run
        .steps
        .iter()
        .map(|step| step.index)
        .chain(run.actions.iter().map(|action| action.step))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let root_costs = run_costs.get(&run.id).copied();
    let header = match root {
        ResolvedRun::Hot(run) => run_list_item(
            run,
            active_metadata.get(&run.id),
            root_costs,
            root.action_count(),
            root.has_reasoning(),
        ),
        ResolvedRun::Projected(_) => run_list_item(
            root.run(),
            root.metadata(),
            root_costs,
            root.action_count(),
            root.has_reasoning(),
        ),
    };
    let mut children = children.to_vec();
    children.sort_by(|left, right| {
        right
            .run()
            .started_at
            .cmp(&left.run().started_at)
            .then_with(|| right.run().seq.cmp(&left.run().seq))
    });
    children.truncate(MAX_SUBAGENTS);
    let subagents = children
        .into_iter()
        .map(|child| {
            let metadata = match &child {
                ResolvedRun::Hot(run) => active_metadata.get(&run.id),
                ResolvedRun::Projected(_) => child.metadata(),
            };
            let costs = run_costs.get(&child.run().id).copied();
            run_list_item(
                child.run(),
                metadata,
                costs,
                child.action_count(),
                child.has_reasoning(),
            )
        })
        .collect();
    Ok(TracePlan {
        arguments,
        run: run.clone(),
        header,
        subagents,
        all_steps,
        displayable_count: 0,
        page_steps: Vec::new(),
        start: 0,
        end: 0,
        position,
        busy_elsewhere,
    })
}

fn page_bounds(
    steps: &[u32],
    limit: usize,
    cursor: Option<u32>,
    direction: Option<TraceDirection>,
) -> (usize, usize) {
    let length = steps.len();
    match direction.unwrap_or(TraceDirection::Forward) {
        TraceDirection::Forward => {
            let start = cursor.map_or(0, |cursor| steps.partition_point(|step| *step < cursor));
            (start, length.min(start.saturating_add(limit)))
        }
        TraceDirection::Backward => {
            let end = cursor.map_or(length, |cursor| {
                steps.partition_point(|step| *step <= cursor)
            });
            (end.saturating_sub(limit), end)
        }
    }
}

/// The Steps and cursors one trace page reads.
struct TracePage<'a> {
    steps: &'a [u32],
    direction: TraceDirection,
    step_cursor: Option<u32>,
    action_cursor: Option<u32>,
    include_internal: bool,
    cap: usize,
    summaries: &'a HashMap<u32, ReasoningSummary>,
    reasoning_text: &'a HashMap<u32, String>,
    process_labels: &'a summary::ProcessLabels,
    links: &'a ComputerLinks,
    bot: Id,
    home: Option<Id>,
}

/// One Step of a trace page, with its first included call and total count.
struct BuiltStep {
    trace: TraceStep,
    start: usize,
    total: usize,
}

/// Builds the Step page within one call budget.
///
/// Calls are allocated in the page's reading direction, so a backward page
/// always ends at the Run's newest work, and a cut Step continues from its
/// next call.
fn build_steps(
    state: &State,
    run: &RunView,
    page: TracePage<'_>,
) -> Result<(Vec<BuiltStep>, Option<u32>), ApiError> {
    let TracePage {
        steps,
        direction,
        step_cursor,
        action_cursor,
        include_internal,
        cap,
        summaries,
        reasoning_text,
        process_labels,
        links,
        bot,
        home,
    } = page;
    let app = summary::AppSummaryContext { links, bot, home };
    let mut plans = Vec::new();
    for step in steps {
        let filtered = run
            .actions
            .iter()
            .filter(|action| action.step == *step && (include_internal || visible(action)))
            .collect::<Vec<_>>();
        let (mut first, mut last) = (0, filtered.len());
        if Some(*step) == step_cursor {
            match direction {
                TraceDirection::Forward => {
                    first = usize::try_from(action_cursor.unwrap_or(0))
                        .unwrap_or(usize::MAX)
                        .min(last);
                }
                TraceDirection::Backward => {
                    if let Some(cursor) = action_cursor {
                        last = usize::try_from(cursor).unwrap_or(usize::MAX).min(last);
                    }
                }
            }
        }
        let recorded = run.steps.iter().find(|recorded| recorded.index == *step);
        plans.push(StepPlan {
            step: *step,
            usage: recorded.and_then(|recorded| recorded.usage),
            web_activities: recorded
                .map(|recorded| recorded.web_activities.clone())
                .unwrap_or_default(),
            filtered,
            first,
            last,
            start: 0,
            end: 0,
        });
    }
    // A closing Step that only wrote the reply's text holds no call and no
    // reasoning, so its row would read as an empty "Step 2". The page and its
    // cursors speak only about Steps that have something to show.
    plans.retain(|plan| {
        !plan.filtered.is_empty()
            || plan.usage.is_some_and(|usage| usage.reasoning > 0)
            || !plan.web_activities.is_empty()
            || summaries.contains_key(&plan.step)
    });

    let mut remaining = cap;
    let mut next_action_cursor = None;
    match direction {
        TraceDirection::Forward => {
            let mut cut = None;
            for (index, plan) in plans.iter_mut().enumerate() {
                let available = plan.last.saturating_sub(plan.first);
                let take = available.min(remaining);
                plan.start = plan.first;
                plan.end = plan.first + take;
                remaining -= take;
                if take < available {
                    next_action_cursor = Some(u32::try_from(plan.first + take).unwrap_or(u32::MAX));
                    cut = Some(index);
                    break;
                }
            }
            if let Some(cut) = cut {
                plans.truncate(cut + 1);
            }
        }
        TraceDirection::Backward => {
            let mut cut = None;
            for (index, plan) in plans.iter_mut().enumerate().rev() {
                let available = plan.last.saturating_sub(plan.first);
                let take = available.min(remaining);
                plan.end = plan.last;
                plan.start = plan.last - take;
                remaining -= take;
                if take < available {
                    next_action_cursor = Some(u32::try_from(plan.start).unwrap_or(u32::MAX));
                    cut = Some(index);
                    break;
                }
            }
            if let Some(cut) = cut {
                plans.drain(..cut);
            }
        }
    }

    let mut inline = InlinePage(INLINE_PAGE_BYTES);
    let mut result = Vec::new();
    let run_active = run.status.is_active();
    for plan in &plans {
        let mut actions = Vec::new();
        for action in &plan.filtered[plan.start..plan.end] {
            actions.push(trace_action(
                state,
                action,
                run_active,
                serde_json::to_string(&action.arguments).map_err(json_error)?,
                &mut inline,
                process_labels,
                Some(&app),
            ));
        }
        let used = plan.end.saturating_sub(plan.start);
        result.push(BuiltStep {
            trace: TraceStep {
                step: plan.step,
                omitted_actions: u32::try_from(plan.filtered.len().saturating_sub(used))
                    .unwrap_or(u32::MAX),
                usage: plan.usage,
                web_activities: plan.web_activities.clone(),
                reasoning: trace_reasoning(
                    plan.usage,
                    summaries.get(&plan.step),
                    reasoning_text.get(&plan.step),
                    &mut inline,
                ),
                actions,
            },
            start: plan.start,
            total: plan.filtered.len(),
        });
    }
    Ok((result, next_action_cursor))
}

fn trace_reasoning(
    usage: Option<neha::usage::Usage>,
    summary: Option<&ReasoningSummary>,
    text: Option<&String>,
    inline: &mut InlinePage,
) -> Option<TraceReasoning> {
    if !usage.is_some_and(|usage| usage.reasoning > 0) && summary.is_none() {
        return None;
    }
    let Some(summary) = summary else {
        return Some(TraceReasoning {
            provided: false,
            redacted: false,
            preview: None,
            text: None,
            inlined: false,
            bytes: 0,
            omitted_bytes: 0,
        });
    };
    let text = if summary.provided {
        text.and_then(|text| inline.text(text).inlined.then(|| text.clone()))
    } else {
        None
    };
    Some(TraceReasoning {
        provided: summary.provided,
        redacted: summary.redacted,
        preview: (!summary.preview.is_empty()).then(|| summary.preview.clone()),
        inlined: text.is_some(),
        text,
        bytes: summary.text_bytes,
        omitted_bytes: summary.omitted_bytes,
    })
}

struct StepPlan<'a> {
    step: u32,
    usage: Option<neha::usage::Usage>,
    web_activities: Vec<WebActivityRecord>,
    filtered: Vec<&'a ActionView>,
    first: usize,
    last: usize,
    start: usize,
    end: usize,
}

fn trace_action(
    state: &State,
    action: &ActionView,
    run_active: bool,
    arguments: String,
    inline: &mut InlinePage,
    process_labels: &summary::ProcessLabels,
    app: Option<&summary::AppSummaryContext<'_>>,
) -> TraceAction {
    let charms = summary::for_action(state, action, process_labels, app);
    TraceAction {
        action: action.id,
        computer: action.computer,
        tool: action.tool.clone(),
        server: action.server,
        status: action.status,
        in_progress: (run_active && !action.finished).then_some(true),
        summary: charms.summary.unwrap_or_else(|| action.tool.clone()),
        result_hint: charms.result_hint,
        arguments: inline.text(&arguments),
        output: inline.text(&action.output),
        error: action
            .error
            .as_deref()
            .map(|error| truncate_bytes(error, TRACE_ERROR_BYTES)),
        exit_code: action.shell.as_ref().and_then(|shell| shell.exit_code),
        truncated: action.truncated,
        omitted_bytes: action.omitted_bytes,
        image: action.image.clone(),
    }
}

fn item_detail(
    run: &RunView,
    arguments: RunItemDetail,
    stored: Option<&StoredReasoning>,
) -> Result<RunItemDetailResult, ApiError> {
    let (reasoning, action) = match arguments.target {
        RunItemTarget::Step { step } => {
            let recorded = run
                .steps
                .iter()
                .find(|recorded| recorded.index == step)
                .ok_or_else(|| ApiError::not_found("no such step"))?;
            (
                Some(StepReasoningDetail {
                    step: recorded.index,
                    provided: stored
                        .as_ref()
                        .is_some_and(|stored| stored.row.text.is_some()),
                    redacted: stored.as_ref().is_some_and(|stored| stored.row.redacted),
                    text: stored.and_then(|stored| stored.row.text.clone()),
                    omitted_bytes: stored.map_or(0, |stored| stored.row.omitted_bytes),
                }),
                None,
            )
        }
        RunItemTarget::Action { action } => {
            let recorded = run
                .actions
                .iter()
                .find(|recorded| recorded.id == action)
                .ok_or_else(|| ApiError::not_found("no such action"))?;
            (
                None,
                Some(ActionDetail {
                    action: recorded.id,
                    tool: recorded.tool.clone(),
                    arguments: recorded.arguments.clone(),
                    output: recorded.output.clone(),
                    error: recorded.error.clone(),
                    exit_code: recorded.shell.as_ref().and_then(|shell| shell.exit_code),
                    truncated: recorded.truncated,
                    omitted_bytes: recorded.omitted_bytes,
                    image: recorded.image.clone(),
                }),
            )
        }
    };
    Ok(RunItemDetailResult {
        run: run.id,
        reasoning,
        action,
    })
}

fn trace(
    state: &State,
    account: Id,
    plan: &TracePlan,
    summaries: &HashMap<u32, ReasoningSummary>,
    reasoning_text: &HashMap<u32, String>,
    links: &ComputerLinks,
) -> Result<RunTraceResult, ApiError> {
    let arguments = &plan.arguments;
    let direction = arguments.direction.unwrap_or(TraceDirection::Forward);
    let run = &plan.run;
    let cwd = trace_cwd_for(state, run, account);
    let step_count = plan.all_steps.len();
    let displayable_count = plan.displayable_count;
    let process_labels = summary::ProcessLabels::from_actions(&run.actions);
    let home = run
        .computer
        .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer));
    let (start, end) = (plan.start, plan.end);

    // A page must stay well inside one frame even when every field needs JSON
    // escaping. Build with a call cap, then measure the serialized page and
    // halve the cap until it fits.
    let mut cap = MAX_TRACE_ACTIONS;
    loop {
        let (built, next_action_cursor) = build_steps(
            state,
            run,
            TracePage {
                steps: &plan.page_steps,
                direction,
                step_cursor: arguments.step_cursor,
                action_cursor: arguments.action_cursor,
                include_internal: arguments.include_internal,
                cap,
                summaries,
                reasoning_text,
                process_labels: &process_labels,
                links,
                bot: run.bot,
                home,
            },
        )?;
        let first_start = built.first().map_or(0, |step| step.start);
        // A backward page continues before `next_action_cursor`; the calls
        // after that boundary still exist.
        let newer_actions = built
            .last()
            .is_some_and(|step| step.start + step.trace.actions.len() < step.total);
        let has_earlier = match direction {
            TraceDirection::Forward => start > 0 || first_start > 0,
            TraceDirection::Backward => start > 0 || next_action_cursor.is_some(),
        };
        let has_later = match direction {
            TraceDirection::Forward => next_action_cursor.is_some() || end < displayable_count,
            TraceDirection::Backward => end < displayable_count || newer_actions,
        };
        let result = RunTraceResult {
            run: plan.header.clone(),
            usage: run.usage,
            position: plan.position,
            busy_elsewhere: plan.busy_elsewhere,
            approval: run.approval,
            question: run.question,
            cwd: cwd.clone(),
            step_count: u32::try_from(step_count).unwrap_or(u32::MAX),
            steps: built.iter().map(|step| step.trace.clone()).collect(),
            has_earlier,
            has_later,
            next_action_cursor,
            subagents: plan.subagents.clone(),
        };
        let size = serde_json::to_vec(&result).map_err(json_error)?.len();
        if size <= PAGE_TARGET_BYTES {
            return Ok(result);
        }
        if cap == 1 {
            return Ok(result);
        }
        cap = (cap / 2).max(1);
    }
}

/// Returns the working directory one Run's trace may show its reader.
///
/// The Run's directory on a Local Computer belongs to that machine's owner.
/// A recorded Computer the projection no longer knows (for example a deleted
/// Computer or a legacy record) fails closed for everyone but the Bot's
/// owner, matching RunContext.
fn trace_cwd_for(state: &State, run: &RunView, account: Id) -> Option<String> {
    match run
        .computer
        .and_then(|computer| state.computers.get(&computer))
    {
        Some(computer) if computer.kind == "local" => (computer.owner == account)
            .then(|| run.cwd.clone())
            .flatten(),
        Some(_) => run.cwd.clone(),
        None => state
            .bots
            .get(&run.bot)
            .is_some_and(|bot| bot.owner == account)
            .then(|| run.cwd.clone())
            .flatten(),
    }
}

struct InlinePage(usize);

impl InlinePage {
    fn text(&mut self, text: &str) -> TraceText {
        let bytes = text.len();
        let fits = bytes <= INLINE_FIELD_BYTES && bytes <= self.0;
        if fits {
            self.0 -= bytes;
        }
        TraceText {
            text: fits.then(|| text.to_owned()),
            inlined: fits,
            bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
        }
    }
}

fn truncate_bytes(text: &str, maximum: usize) -> String {
    if text.len() <= maximum {
        return text.to_owned();
    }
    let mut end = maximum.saturating_sub(3);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::{State, trace_cwd_for, truncate_bytes};

    #[test]
    fn truncation_keeps_utf8_characters_whole() {
        let text = "é".repeat(500);
        let cut = truncate_bytes(&text, 50);
        assert!(cut.len() <= 50, "{} bytes", cut.len());
        assert!(cut.ends_with('…'), "{cut}");
        assert!(cut.chars().count() <= 24, "{cut}");
        assert_eq!(truncate_bytes("short", 10), "short");
    }

    #[test]
    fn a_run_trace_hides_a_local_or_unknown_directory_from_a_non_owner() {
        use neha::id::Id;
        use neha::record::ComputerSharing;

        let owner = Id::new();
        let other = Id::new();
        let mut bot = crate::commands::fixtures::bot_view();
        bot.owner = owner;
        let local = Id::new();
        let hosted = Id::new();
        let mut state = State::default();
        state.bots.insert(bot.id, bot.clone());
        for (computer, kind) in [(local, "local"), (hosted, "hosted")] {
            state.computers.insert(
                computer,
                neha_record::entities::recorded_computer(
                    computer,
                    owner,
                    kind.to_owned(),
                    "/home/ada/private".to_owned(),
                    "Machine".to_owned(),
                    ComputerSharing::Shared,
                    false,
                    None,
                    None,
                    None,
                )
                .expect("a Computer view"),
            );
        }
        let mut run = crate::commands::fixtures::run_view(None);
        run.bot = bot.id;
        run.cwd = Some("/home/ada/private".to_owned());

        run.computer = Some(local);
        assert_eq!(
            trace_cwd_for(&state, &run, owner).as_deref(),
            Some("/home/ada/private")
        );
        assert_eq!(
            trace_cwd_for(&state, &run, other),
            None,
            "a non-owner sees no Local directory"
        );

        // A known non-Local Computer is not another User's host directory.
        run.computer = Some(hosted);
        assert_eq!(
            trace_cwd_for(&state, &run, other).as_deref(),
            Some("/home/ada/private")
        );

        // A deleted or unrecorded Computer fails closed for non-owners; the
        // Bot's owner still sees its own Run's directory.
        for missing in [Some(Id::new()), None] {
            run.computer = missing;
            assert_eq!(trace_cwd_for(&state, &run, other), None);
            assert_eq!(
                trace_cwd_for(&state, &run, owner).as_deref(),
                Some("/home/ada/private")
            );
        }
    }
}
