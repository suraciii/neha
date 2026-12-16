//! Paginated, read-only views of a Run's recorded work.

use std::collections::{BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::seq::Seq;
use neha::surface::{
    ActionDetail, RunCreatedBot, RunItemDetail, RunItemDetailResult, RunItemTarget, RunList,
    RunListItem, RunListResult, RunSummary, RunTrace, RunTraceResult, StepReasoningDetail,
    TraceAction, TraceDirection, TraceReasoning, TraceStep, TraceText,
};
use neha_loop::tools;
use serde_json::Value;

use crate::commands::ensure_result_size;
use crate::error::ApiError;
use crate::identity::Account;
use crate::state::{ActionView, MessageView, RunStatus, RunView, State, StateAccess};
use crate::store::read::{RunListQuery, RunSnapshot, RunSnapshotBatch};
use crate::store::{ReasoningSummary, StoredReasoning, StoredRunMetadata};

use super::choose_run;
use crate::commands::{
    CommandContext, Outcome, json_error, read as read_command_state, store_error,
};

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
const SUMMARY_CHARS: usize = 180;
/// The calls one reply's folded line carries. A longer Run still counts every
/// call in `action_count`; this bounds the list a Message read returns.
const MAX_SUMMARY_ACTIONS: usize = 24;

/// A Run resolved from one SQL snapshot. Terminal bodies always come from the
/// projection; only active execution state is overlaid from Hot memory.
#[derive(Clone)]
enum ResolvedRun {
    Hot(RunView),
    Projected(RunSnapshot),
}

impl ResolvedRun {
    fn run(&self) -> &RunView {
        match self {
            Self::Hot(run) => run,
            Self::Projected(snapshot) => &snapshot.run,
        }
    }

    fn metadata(&self) -> Option<&StoredRunMetadata> {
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
            Self::Projected(snapshot) => u32::try_from(
                snapshot
                    .action_tools
                    .iter()
                    .filter(|action| visible_tool(&action.tool, action.server))
                    .count(),
            )
            .unwrap_or(u32::MAX),
        }
    }
}

/// Lists the Runs the caller acts for, newest first.
pub(crate) async fn run_list(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: RunList,
) -> Result<Outcome, ApiError> {
    let limit = page_limit(arguments.limit, MAX_LIST_PAGE)?;
    let projected_thread = match arguments.thread {
        Some(thread) => context
            .store
            .reader()
            .thread(None, thread)
            .await
            .map_err(store_error)?,
        None => None,
    };
    let (query, active) = read_state(context.state, |state| {
        list_plan(
            state,
            account.id,
            arguments,
            limit,
            projected_thread.as_ref(),
        )
    })?;
    let batch = context.store.run_page(query).await.map_err(store_error)?;
    let mut resolved = read_state(context.state, |state| {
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
        .store
        .run_metadata(&active_ids)
        .await
        .map_err(store_error)?;
    resolved.retain(|run| ensure_resolved_readable(context.state, account.id, run).is_ok());
    resolved.sort_by(|left, right| {
        std::cmp::Reverse(cursor(left.run())).cmp(&std::cmp::Reverse(cursor(right.run())))
    });
    let has_more = resolved.len() > limit;
    resolved.truncate(limit);
    let next_cursor =
        (has_more && !resolved.is_empty()).then(|| cursor(resolved[resolved.len() - 1].run()));
    let run_ids: Vec<Id> = resolved.iter().map(|run| run.run().id).collect();
    let run_costs = context.store.run_costs(&run_ids).await.unwrap_or_default();
    let result = RunListResult {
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
    };
    let outcome = read_command_state(context.state, |_| {
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run list exceeds one frame")?;
    Ok(outcome)
}

/// Reads one page of a Run's steps and external tool calls.
pub(crate) async fn run_trace(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: RunTrace,
) -> Result<Outcome, ApiError> {
    let root = resolve_run(context, account, arguments.run).await?;
    let children_batch = context
        .store
        .run_children(arguments.run, account.id, root.run().chat, MAX_SUBAGENTS)
        .await
        .map_err(store_error)?;
    let children = read_state(context.state, |state| {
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
        .store
        .run_metadata(&active_ids)
        .await
        .map_err(store_error)?;
    let mut cost_ids: Vec<Id> = children.iter().map(|child| child.run().id).collect();
    cost_ids.push(root.run().id);
    let run_costs = context.store.run_costs(&cost_ids).await.unwrap_or_default();
    let position = if root.run().status == RunStatus::Queued {
        Some(
            context
                .store
                .reader()
                .queue_place(crate::store::read::QueuePlaceQuery {
                    bot: root.run().bot,
                    before: root.run().seq,
                })
                .await
                .map_err(store_error)?,
        )
    } else {
        None
    };
    let plan = trace_plan(
        &root,
        &children,
        &active_metadata,
        &run_costs,
        position,
        arguments,
    )?;
    let summaries = context
        .store
        .reasoning_summaries(plan.run.id, &plan.page_steps)
        .await
        .map_err(store_error)?;
    ensure_resolved_readable(context.state, account.id, &root)?;
    let small_steps = summaries
        .values()
        .filter(|summary| summary.provided && summary.text_bytes <= INLINE_FIELD_BYTES as u64)
        .map(|summary| summary.step)
        .collect::<Vec<_>>();
    let reasoning_text = context
        .store
        .reasoning_texts(plan.run.id, &small_steps)
        .await
        .map_err(store_error)?;
    ensure_resolved_readable(context.state, account.id, &root)?;
    let outcome = read_command_state(context.state, |state| {
        let result = trace(state, account.id, &plan, &summaries, &reasoning_text)?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run trace exceeds one frame")?;
    Ok(outcome)
}

/// Reads one action or one step's complete stored reasoning.
pub(crate) async fn run_item_detail(
    context: &CommandContext<'_>,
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
                .store
                .reasoning(arguments.run, *step)
                .await
                .map_err(store_error)?;
            ensure_resolved_readable(context.state, account.id, &resolved)?;
            stored
        }
        RunItemTarget::Action { .. } => None,
    };
    let outcome = read_command_state(context.state, |_| {
        let result = item_detail(run, arguments, stored.as_ref())?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run item exceeds one frame")?;
    Ok(outcome)
}

/// Adds the optional Run entry to Bot replies the caller may inspect.
pub(crate) async fn fill_run_summaries(
    store: &dyn crate::store::RecordBackend,
    state: crate::state::StateRef<'_>,
    account: Id,
    messages: &mut [MessageView],
) -> Result<(), ApiError> {
    let ids = summary_run_ids(messages);
    let batch = store.runs_by_ids(ids.clone()).await.map_err(store_error)?;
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
    // One Run shows its entry once: on its reply, or on its last Bot Message
    // when the page does not carry that reply. An intermediate File or Card
    // Message never repeats the entry.
    let mut entries = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if matches!(message.author, neha::record::Author::Bot(_))
            && let Some(run) = message.run
        {
            entries.insert(run, index);
        }
    }
    for (run, index) in entries.iter_mut() {
        let Some(reply) = by_id.get(run).and_then(|run| run.run().reply) else {
            continue;
        };
        if let Some(found) = messages
            .iter()
            .position(|message| message.id == reply && message.run == Some(*run))
        {
            *index = found;
        }
    }
    for (index, message) in messages.iter_mut().enumerate() {
        message.run_summary = None;
        if !matches!(message.author, neha::record::Author::Bot(_)) {
            continue;
        }
        let Some(run) = message.run.and_then(|run| by_id.get(&run)) else {
            continue;
        };
        if entries.get(&run.run().id) != Some(&index) {
            continue;
        }
        let action_count = run.action_count();
        let has_reasoning = run.has_reasoning()
            || metadata
                .get(&run.run().id)
                .is_some_and(|metadata| metadata.has_reasoning);
        let (actions, action_counts, failed_count) = summary_actions(run);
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
    state: crate::state::StateRef<'_>,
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
    run: &ResolvedRun,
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
    let calls: Vec<neha::surface::RunSummaryAction> = match run {
        ResolvedRun::Hot(run) => run
            .actions
            .iter()
            .filter(|action| visible(action))
            .map(|action| {
                let summary = match (action.server, action.tool.as_str()) {
                    (None, tools::SHELL) => shell_action_summary(
                        action.arguments.get("command").and_then(Value::as_str),
                        action.shell.as_ref().and_then(|shell| shell.exit_code),
                    ),
                    (None, tools::RUN_SKILL_SCRIPT) => {
                        skill_script_summary(action.script.as_deref())
                    }
                    _ => None,
                };
                neha::surface::RunSummaryAction {
                    tool: action.tool.clone(),
                    server: action.server,
                    path: action_path(action),
                    status: Some(action.status),
                    summary,
                    error: summary_error(action.error.as_deref()),
                }
            })
            .collect(),
        ResolvedRun::Projected(snapshot) => snapshot
            .action_tools
            .iter()
            .filter(|action| visible_tool(&action.tool, action.server))
            .map(|action| {
                let summary = match (action.server, action.tool.as_str()) {
                    (None, tools::SHELL) => {
                        shell_action_summary(action.command.as_deref(), action.exit_code)
                    }
                    (None, tools::RUN_SKILL_SCRIPT) => {
                        skill_script_summary(action.script.as_deref())
                    }
                    _ => None,
                };
                neha::surface::RunSummaryAction {
                    tool: action.tool.clone(),
                    server: action.server,
                    path: action.path.clone(),
                    status: Some(action.status),
                    summary,
                    error: summary_error(action.error.as_deref()),
                }
            })
            .collect(),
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

/// Concise one-line summary for a `shell` action: first non-empty command line
/// clipped to 120 characters, plus any non-zero exit code.
fn shell_action_summary(command: Option<&str>, exit_code: Option<i32>) -> Option<String> {
    let first_line = command
        .and_then(|value| value.lines().find(|line| !line.trim().is_empty()))
        .map(str::trim)
        .unwrap_or_default();
    let mut text = if first_line.is_empty() {
        String::new()
    } else {
        clipped(&one_line(first_line), 120)
    };
    if let Some(code) = exit_code
        && code != 0
    {
        if text.is_empty() {
            text = format!("exit {code}");
        } else {
            text.push_str(&format!(" · exit {code}"));
        }
    }
    (!text.is_empty()).then_some(text)
}

/// Concise one-line summary for a `run_skill_script` action.
fn skill_script_summary(script: Option<&str>) -> Option<String> {
    let script = script.map(str::trim).unwrap_or_default();
    (!script.is_empty()).then(|| clipped(&one_line(script), 120))
}

/// Concise one-line error for a failed action on the folded summary line.
fn summary_error(error: Option<&str>) -> Option<String> {
    let error = error.map(str::trim).unwrap_or_default();
    (!error.is_empty()).then(|| clipped(&one_line(error), 140))
}

/// The path a file tool named, as the folded line shows its last name.
fn action_path(action: &ActionView) -> Option<String> {
    if action.server.is_some()
        || !matches!(
            action.tool.as_str(),
            tools::READ_FILE | tools::WRITE_FILE | tools::LIST_FILES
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
    state: crate::state::StateRef<'_>,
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
    state: crate::state::StateRef<'_>,
    account: Id,
    run: &ResolvedRun,
) -> Result<(), ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    ensure_projected_readable(&state, account, run.run())
}

async fn resolve_run(
    context: &CommandContext<'_>,
    account: &Account,
    run: Id,
) -> Result<ResolvedRun, ApiError> {
    let mut snapshot = context.store.run_snapshot(run).await.map_err(store_error)?;
    let reread = read_state(context.state, |state| {
        Ok(!state.runs.contains_key(&run)
            && snapshot.as_ref().is_some_and(|snap| active(&snap.run)))
    })?;
    if reread {
        snapshot = context.store.run_snapshot(run).await.map_err(store_error)?;
    }
    read_state(context.state, |state| {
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
    projected_thread: Option<&crate::state::ThreadView>,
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

fn visible(action: &ActionView) -> bool {
    visible_tool(&action.tool, action.server)
}

fn visible_tool(tool: &str, server: Option<Id>) -> bool {
    tools::is_computer(tool) || tool == tools::RUN_SKILL_SCRIPT || server.is_some()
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
    costs: Option<crate::billing::RunCostTotals>,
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
        error: run.error.as_deref().map(|error| clipped(error, 200)),
    }
}

/// The State-owned page boundaries read before any Store I/O.
struct TracePlan {
    arguments: RunTrace,
    run: RunView,
    header: RunListItem,
    subagents: Vec<RunListItem>,
    all_steps: Vec<u32>,
    page_steps: Vec<u32>,
    start: usize,
    end: usize,
    position: Option<u32>,
}

fn trace_plan(
    root: &ResolvedRun,
    children: &[ResolvedRun],
    active_metadata: &HashMap<Id, StoredRunMetadata>,
    run_costs: &HashMap<Id, crate::billing::RunCostTotals>,
    position: Option<u32>,
    arguments: RunTrace,
) -> Result<TracePlan, ApiError> {
    let limit = page_limit(arguments.limit, MAX_TRACE_PAGE)?;
    let direction = arguments.direction.unwrap_or(TraceDirection::Forward);
    let run = root.run();
    let all_steps = run
        .steps
        .iter()
        .map(|step| step.index)
        .chain(run.actions.iter().map(|action| action.step))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let (start, end) = page_bounds(&all_steps, limit, arguments.step_cursor, Some(direction));
    let page_steps = all_steps[start..end].to_vec();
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
        page_steps,
        start,
        end,
        position,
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
    } = page;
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
    for plan in &plans {
        let mut actions = Vec::new();
        for action in &plan.filtered[plan.start..plan.end] {
            actions.push(trace_action(
                state,
                action,
                serde_json::to_string(&action.arguments).map_err(json_error)?,
                &mut inline,
            ));
        }
        let used = plan.end.saturating_sub(plan.start);
        result.push(BuiltStep {
            trace: TraceStep {
                step: plan.step,
                omitted_actions: u32::try_from(plan.filtered.len().saturating_sub(used))
                    .unwrap_or(u32::MAX),
                usage: plan.usage,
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
    filtered: Vec<&'a ActionView>,
    first: usize,
    last: usize,
    start: usize,
    end: usize,
}

fn trace_action(
    state: &State,
    action: &ActionView,
    arguments: String,
    inline: &mut InlinePage,
) -> TraceAction {
    TraceAction {
        action: action.id,
        computer: action.computer,
        tool: action.tool.clone(),
        server: action.server,
        status: action.status,
        summary: summary(state, action),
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
) -> Result<RunTraceResult, ApiError> {
    let arguments = &plan.arguments;
    let direction = arguments.direction.unwrap_or(TraceDirection::Forward);
    let run = &plan.run;
    let cwd = trace_cwd_for(state, run, account);
    let step_count = plan.all_steps.len();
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
            TraceDirection::Forward => next_action_cursor.is_some() || end < step_count,
            TraceDirection::Backward => end < step_count || newer_actions,
        };
        let result = RunTraceResult {
            run: plan.header.clone(),
            position: plan.position,
            approval: run.approval,
            question: run.question,
            cwd: cwd.clone(),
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

fn summary(state: &State, action: &ActionView) -> String {
    let arguments = &action.arguments;
    let text = match action.tool.as_str() {
        _ if action.server.is_some() => {
            let server = action
                .server
                .and_then(|server| state.mcps.iter().find(|view| view.server == server))
                .map_or_else(
                    || {
                        action
                            .server
                            .map_or_else(String::new, |server| server.to_string())
                    },
                    |server| server.name.clone(),
                );
            with_scalar(format!("{server} / {}", action.tool), arguments)
        }
        tools::SHELL => {
            let command = argument(arguments, "command");
            let command = command.lines().next().unwrap_or_default().trim_start();
            let mut summary = clipped(command, 120);
            if let Some(code) = action.shell.as_ref().and_then(|shell| shell.exit_code)
                && code != 0
            {
                summary.push_str(&format!(" · exit {code}"));
            }
            summary
        }
        tools::READ_FILE => argument(arguments, "path"),
        tools::WRITE_FILE => {
            let bytes = arguments
                .get("content")
                .and_then(Value::as_str)
                .map_or(0, str::len);
            format!("{} · {bytes} bytes", argument(arguments, "path"))
        }
        tools::LIST_FILES => {
            let path = argument(arguments, "path");
            if path.is_empty() {
                ".".to_owned()
            } else {
                path
            }
        }
        tools::SCREENSHOT => "Screenshot".to_owned(),
        tools::SCREEN_ACT => screen_act_summary(arguments),
        tools::APP_TYPE_SECRET => {
            let entry = argument(arguments, "entry");
            let field = argument(arguments, "field");
            if field.is_empty() {
                format!("type secret {entry}")
            } else {
                format!("type secret {entry} ({field})")
            }
        }
        tools::RUN_SKILL_SCRIPT => {
            let skill = action
                .skill
                .and_then(|skill| state.skill(skill))
                .map_or_else(
                    || {
                        action
                            .skill
                            .map_or_else(String::new, |skill| skill.to_string())
                    },
                    |skill| skill.name.clone(),
                );
            format!("{skill} / {}", action.script.as_deref().unwrap_or_default())
        }
        tool => with_scalar(tool.to_owned(), arguments),
    };
    clipped(&one_line(&text), SUMMARY_CHARS)
}

fn with_scalar(prefix: String, arguments: &Value) -> String {
    match arguments.as_object().and_then(|object| {
        object.values().find_map(|value| match value {
            Value::String(_) | Value::Number(_) | Value::Bool(_) => Some(scalar(Some(value))),
            _ => None,
        })
    }) {
        Some(value) => format!("{prefix} · {}", clipped(&value, 60)),
        None => prefix,
    }
}

fn argument(arguments: &Value, name: &str) -> String {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn scalar(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    }
}

/// Summarizes one `screen_act` batch by its first actions.
///
/// The model writes the batch; the reader needs the shape of what it did, not
/// every coordinate. Three actions name the sequence and the rest stay a
/// count.
fn screen_act_summary(arguments: &Value) -> String {
    let Some(actions) = arguments.get("actions").and_then(Value::as_array) else {
        return "Screen".to_owned();
    };
    if actions.is_empty() {
        return "Screen".to_owned();
    }
    let mut parts: Vec<String> = actions.iter().take(3).map(screen_action_summary).collect();
    if actions.len() > parts.len() {
        parts.push("…".to_owned());
    }
    parts.join(" → ")
}

/// Summarizes one action of a `screen_act` batch.
fn screen_action_summary(action: &Value) -> String {
    let kind = action
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let point = || format!("({}, {})", scalar(action.get("x")), scalar(action.get("y")));
    match kind {
        "left_click" => format!("click {}", point()),
        "double_click" => format!("double click {}", point()),
        "triple_click" => format!("triple click {}", point()),
        "right_click" => format!("right click {}", point()),
        "mouse_move" => format!("move pointer to {}", point()),
        "left_click_drag" => format!(
            "drag ({}, {}) → ({}, {})",
            scalar(action.get("start_x")),
            scalar(action.get("start_y")),
            scalar(action.get("end_x")),
            scalar(action.get("end_y")),
        ),
        "left_mouse_down" => "press left button".to_owned(),
        "left_mouse_up" => "release left button".to_owned(),
        "type" => {
            let text = argument(action, "text");
            format!(
                "type \"{}\"",
                clipped(text.lines().next().unwrap_or_default(), 60)
            )
        }
        "type_secret" => {
            let entry = argument(action, "entry");
            let field = argument(action, "field");
            if field.is_empty() {
                format!("type secret {entry}")
            } else {
                format!("type secret {entry} ({field})")
            }
        }
        "key" => format!("key {}", argument(action, "keys")),
        "scroll" => {
            let direction = argument(action, "direction");
            let amount = action
                .get("amount")
                .map_or_else(|| "1".to_owned(), |amount| scalar(Some(amount)));
            if direction.is_empty() {
                "scroll".to_owned()
            } else {
                format!("scroll {direction} {amount}")
            }
        }
        "cursor_position" => "cursor position".to_owned(),
        "wait" => format!("wait {} ms", scalar(action.get("ms"))),
        other => other.to_owned(),
    }
}

fn one_line(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn clipped(text: &str, maximum: usize) -> String {
    let mut result = String::new();
    for character in text.chars().take(maximum.saturating_sub(1)) {
        result.push(character);
    }
    if text.chars().count() >= maximum {
        result.push('…');
    }
    result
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
    use neha::record::ActionStatus;
    use serde_json::{Value, json};

    use super::{ActionView, State, clipped, one_line, summary, trace_cwd_for, truncate_bytes};

    fn action(tool: &str, arguments: Value) -> ActionView {
        ActionView {
            id: neha::id::Id::new(),
            step: 1,
            tool: tool.to_owned(),
            arguments,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: String::new(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
        }
    }

    #[test]
    fn clipping_and_truncation_keep_utf8_characters_whole() {
        let text = "é".repeat(500);
        let folded = clipped(&text, 120);
        assert_eq!(folded.chars().count(), 120, "{folded}");
        assert!(folded.ends_with('…'), "{folded}");
        let cut = truncate_bytes(&text, 50);
        assert!(cut.len() <= 50, "{} bytes", cut.len());
        assert!(cut.ends_with('…'), "{cut}");
        assert!(cut.chars().count() <= 24, "{cut}");
        assert_eq!(truncate_bytes("short", 10), "short");
        assert_eq!(one_line("a\nb\u{1b}c"), "a b c");
    }

    #[test]
    fn a_screen_act_summary_names_its_first_actions() {
        let state = State::default();
        assert_eq!(
            summary(
                &state,
                &action(
                    "screen_act",
                    json!({"actions": [
                        {"kind": "left_click", "x": 12, "y": 34},
                        {"kind": "type", "text": "hello\nworld"},
                        {"kind": "key", "keys": "Return"},
                        {"kind": "wait", "ms": 500},
                    ]})
                )
            ),
            "click (12, 34) → type \"hello\" → key Return → …"
        );
        assert_eq!(
            summary(
                &state,
                &action(
                    "screen_act",
                    json!({"actions": [
                        {"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 3},
                        {"kind": "cursor_position"},
                    ]})
                )
            ),
            "scroll down 3 → cursor position"
        );
        assert_eq!(
            summary(&state, &action("screen_act", json!({"actions": []}))),
            "Screen"
        );
        assert_eq!(summary(&state, &action("screen_act", json!({}))), "Screen");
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
                crate::entities::recorded_computer(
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
