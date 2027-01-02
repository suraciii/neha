//! Model execution for new and resumed Runs.
//!
//! This module owns the request loop, completion writes, and the recovery
//! actions around an execution. Prompt and history projection live in
//! [`super::prompt`]. The command surface supplies its Computer runtime and
//! reasoning redaction through narrow traits so this module never depends on
//! command handlers.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use neha::computer::{Action, ComputerRuntime, Picture};
use neha::id::Id;
use neha::model::RunFailureCode;
use neha::record::{
    ActionStatus as RecordedActionStatus, Author, Compacted, Event, EventDraft, EventKind,
    RunOrigin,
};
use neha::surface::{ProviderProtocol, Thinking, ThinkingLevel};
use neha::usage::ProviderScope;
use neha::vault::SecretString;
use neha_loop::model::Message as LoopMessage;
use neha_loop::{
    Continuation, LongRunCheckpoint, LoopError, Resume, RunOutcome, RunRequest, Yield,
    estimate_tokens, estimate_tokens_with_system, retain_tokens, soft_line_threshold,
};
use serde_json::{Value, json};

use crate::error::BotError;
use crate::ports::{
    BotBlobPort, BotComputerPort, BotHost, BotLinksPort, BotModelPort, PrivateModelCall,
    RunWebSearchRefresh,
};
use crate::runtime::SharedRuntime;
use neha::diagnostics::scrub_error;
use neha_record::conversation::drafts::MessageDraft;
use neha_record::conversation::route::resolve_message_mentions;
use neha_record::state::{
    ActionView, ComputerView, ModelView, ProviderView, RunStatus, StateAccess,
};
use neha_record::store::read::{BotReplyQuery, HistoryRequest};
use neha_record::store::{AppendRequest, ProjectedStore};

use super::journal::{
    CallIndex, Compactor, InstructionState, McpCatalog, PreparedCompaction, PromptParts,
    ReasoningRedactor, RunLog, RunRecorder, ToolCatalog, TrustedMcp, append_compacted_references,
    plan_flushed_note, summary_message, summary_up_to_at,
};
use super::lifecycle::{ContinuePlan, PendingRun, RecoveryPlan, known_usage, run_is_active};
use super::prompt::{
    PromptCapabilities, attach_current_turn_pictures, compaction_span_from_snapshot,
    current_turn_user_indices, history_has_file_pointer, history_messages_from_snapshot,
    load_history_snapshot,
};
use super::queue::BackgroundCompactionGuard;
use super::{RunDeps, RunQueue};

/// The action capabilities the execution loop needs from its Computer adapter.
pub trait RunActionRuntime: ComputerRuntime + neha_loop::run::Runtime + Send + Sync {
    /// Returns the Vault values a recovered action's output must be scrubbed with.
    fn recovered_action_values(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<SecretString>, String>> + Send;

    /// Builds the text scrubber for one recovered action's values.
    fn scrubbed(&self, values: &[SecretString]) -> super::redaction::Scrubbed;
}

/// The prepared inputs and capabilities one Model execution uses.
pub struct RunExecution<'a, R> {
    pub store: &'a ProjectedStore,
    pub state: neha_record::state::StateRef<'a>,
    pub model: &'a dyn BotModelPort,
    pub events: &'a tokio::sync::broadcast::Sender<Arc<Event>>,
    pub blobs: &'a dyn BotBlobPort,
    pub computer: &'a dyn BotComputerPort,
    pub pending: PendingRun,
    pub history: Vec<neha_loop::Message>,
    pub continuation: Option<Continuation>,
    pub resume: Option<Resume>,
    pub base_usage: neha::usage::Usage,
    pub recovery: Option<(u32, Option<ActionView>)>,
    pub offered: OfferedTools,
    pub runs: &'a RunQueue,
    /// The Space handles a background compaction after this Run needs to own.
    pub deps: RunDeps,
    pub log: RunLog<'a>,
    pub reasoning_redactor: &'a dyn ReasoningRedactor,
    pub runtime: R,
    pub provider_protocol: fn(&ProviderView) -> Result<ProviderProtocol, BotError>,
    pub meter: Option<Arc<neha_record::billing::RunUsageMeter>>,
    pub yielded_run: Option<Id>,
}

/// What a finished entry point left for the pump.
pub enum Finished {
    /// The run wrote events; the pump streams them.
    Completed(#[cfg_attr(not(test), allow(dead_code))] Vec<Event>),
    /// The run is waiting on a User response or screen control and wrote no final event.
    Waiting,
    /// The acting User stopped the run, and the stop command already recorded
    /// its end and settled the run's command.
    Cancelled,
    /// A final answer raced a steer: the reply is recorded, the Run did not
    /// end, and the caller continues at the next step to read the Message.
    SteersPending,
    /// The Pod began draining at a safe point: the Run keeps its place in the
    /// record and its new owner resumes it. No cancel or failure was written.
    Draining,
}

/// The deterministic cache-affinity key one Run's Conversation sends.
///
/// The key hashes the Bot, the Chat, and the Thread (or the Chat itself as the
/// root of a Conversation with no Thread), plus the Subagent identity when the
/// Run is one. It carries no User text, and it stays the same for every step
/// and every later Run in the same place, so a Provider routes them to one
/// warm cache while another Bot, Thread, or Subagent keeps its own.
pub fn cache_key_for_run(state: neha_record::state::StateRef<'_>, run: Id) -> Option<String> {
    let state = state.read().ok()?;
    let run = state.runs.get(&run)?;
    let thread_or_root = state.run_thread_id(run).unwrap_or(run.chat);
    let input = match run.subagent {
        Some(subagent) => {
            format!(
                "v1:{}:{}:{thread_or_root}:sub:{subagent}",
                run.bot, run.chat
            )
        }
        None => format!("v1:{}:{}:{thread_or_root}", run.bot, run.chat),
    };
    let digest = neha::blob::digest(input.as_bytes());

    Some(format!("neha:{}", &digest[..32]))
}

/// Compacts a Chat's history before a run when the projection reaches the
/// Model's threshold.
///
/// The silent turn writes what the Bot has not written down, the summary
/// replaces the oldest span, and the request reads the summary and the text
/// after the cut. A conversation with no span to cut, or one whose summary
/// failed, keeps its whole history: the run goes on either way.
///
/// The offered tool table with the Run's routed web tools only.
///
/// The Space's web routing decides whether this Run may call `web_search` or
/// `web_fetch`; every other offered tool stays. The catalog behind the table
/// is untouched, so a loaded-tools replay still resolves a later seat.
fn web_offered_tools(
    pending: &PendingRun,
    tools: &[neha_loop::ToolSpec],
) -> Vec<neha_loop::ToolSpec> {
    tools
        .iter()
        .filter(|tool| match tool.name.as_str() {
            neha::tool::WEB_SEARCH => pending.web_search.offer_web_search,
            neha::tool::WEB_FETCH => pending.web_search.offer_web_fetch,
            _ => true,
        })
        .cloned()
        .collect()
}

/// The compaction is Model work a stopped Run must neither start nor finish:
/// a stop that lands while it runs ends the flush or the summary where it is,
/// and nothing is recorded for the Run the User already ended.
#[allow(clippy::too_many_arguments)]
pub async fn compact_history(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    log: &RunLog<'_>,
    compactor: &Compactor<'_>,
    pending: &PendingRun,
    offered: &OfferedTools,
    history: Vec<LoopMessage>,
    history_cursors: Vec<crate::run::HistoryCursor>,
    initial_memory_window: Option<crate::run::HistoryMemoryWindow>,
    snapshot: &neha_record::store::read::HistorySnapshot,
    stopped_message_seqs: &[neha::seq::Seq],
    prior_tool_traces: &[crate::run::PriorRunToolTrace],
) -> (
    Vec<LoopMessage>,
    Vec<crate::run::HistoryCursor>,
    Option<crate::run::HistoryMemoryWindow>,
    Option<neha_record::store::read::HistorySnapshot>,
) {
    if pending.subagent.is_some() || pending.model.context_limit == 0 {
        return (history, history_cursors, initial_memory_window, None);
    }
    // The stop command signals this channel after it records the Run's end.
    let (_cancel_hold, mut cancel) = log.runs().hold_cancel(pending.run);
    let Some(threshold) =
        neha_loop::context_threshold(pending.model.context_limit, pending.model.max_output)
    else {
        return (history, history_cursors, initial_memory_window, None);
    };
    // Pressure compaction keeps the input budget's retention share of recent
    // Chat history raw; a short conversation stays whole.
    let retain = neha_loop::retain_tokens(pending.model.context_limit, pending.model.max_output)
        .unwrap_or(0);
    let bot_memories = store
        .reader()
        .bot_memories(pending.bot.id, true)
        .await
        .unwrap_or_default();
    let system_prompt =
        super::prompt::prompt_parts_for_with_previews_and_memories_and_locale_and_capabilities(
            state,
            &pending.bot.name,
            pending.bot.id,
            pending.chat.id(),
            pending.run,
            pending.acting,
            &offered.skills,
            &offered.mcp.prompt_catalog(),
            &offered.unavailable_mcps,
            Some(log.links()),
            &bot_memories,
            pending.locale.as_deref(),
            log.parts.capabilities,
        );
    let static_system_bytes = system_prompt.static_bytes;
    let system = LoopMessage::system(system_prompt.text);
    // The pre-run flush, summary, and threshold reuse the Run's offered tool
    // table with the same web tools the Run's own steps will offer: a search
    // the Space did not route to this Run must not be advertised in the
    // cached prefix or counted in its budget.
    let tools = web_offered_tools(pending, &offered.tools);
    // The threshold must see the tool traces that the Run will actually read.
    // Keep the real history clean for cursor-based annotations; only the
    // estimate uses this projected copy.
    let history_with_traces = if prior_tool_traces.is_empty() {
        None
    } else {
        let Ok(state_guard) = state.read() else {
            return (history, history_cursors, initial_memory_window, None);
        };
        let mut projected = history.clone();
        super::prompt::insert_prior_tool_traces(
            &mut projected,
            &history_cursors,
            initial_memory_window.is_some_and(|window| window.has_summary),
            snapshot,
            prior_tool_traces,
            &state_guard,
            &offered.mcp,
        );
        Some(projected)
    };
    if neha_loop::estimate_tokens_with_system(
        Some(&system),
        history_with_traces.as_deref().unwrap_or(&history),
        &tools,
    ) < threshold
    {
        return (history, history_cursors, initial_memory_window, None);
    }
    // The Bot-reply gate keeps the event history: every Bot write in the
    // Thread after the prior summary counts, even when a later human write
    // reuses the same Message ID and the prompt shows only the human row.
    let thread = snapshot
        .message(pending.message)
        .and_then(|message| message.thread_id);
    let prior_seq = snapshot
        .compactions
        .iter()
        .find(|view| {
            view.bot == pending.bot.id && view.thread == thread && view.up_to_seq < snapshot.cutoff
        })
        .map(|view| crate::run::journal::compaction_reply_anchor(view, snapshot.cutoff));
    let bot_replied = match prior_seq {
        None => true,
        Some(seq) => match store
            .reader()
            .bot_replied_since(neha_record::store::read::BotReplyQuery {
                chat: pending.chat.id(),
                thread,
                after: seq,
                upto: snapshot.cutoff,
            })
            .await
        {
            Ok(replied) => replied,
            Err(_) => return (history, history_cursors, initial_memory_window, None),
        },
    };
    let plan = {
        let Ok(state) = state.read() else {
            return (history, history_cursors, initial_memory_window, None);
        };
        compaction_span_from_snapshot(
            snapshot,
            &state,
            Some(pending.message),
            bot_replied,
            retain,
            prior_tool_traces,
            &offered.mcp,
        )
    };
    let Some(mut plan) = plan else {
        return (history, history_cursors, initial_memory_window, None);
    };
    // The summary span covers only the Chat Messages before the cut. Annotate
    // those Messages with the cursors they actually hold, then add the tool
    // traces whose target reply (or next visible Message) is inside that span.
    {
        let Ok(state_guard) = state.read() else {
            return (history, history_cursors, initial_memory_window, None);
        };
        super::prompt::attach_span_prior_traces(
            &mut plan.span,
            &history_cursors,
            initial_memory_window.is_some_and(|window| window.has_summary),
            snapshot,
            plan.up_to_seq,
            stopped_message_seqs,
            prior_tool_traces,
            &state_guard,
            &offered.mcp,
        );
    }
    // A stop that landed while the plan was read starts no Model work. This
    // run attempts one compaction: a summary that fails after a flush that
    // wrote notes leaves the notes in the record and the run with its
    // original history; the loop does not flush the same cut again.
    if cancel.is_cancelled() {
        return (history, history_cursors, initial_memory_window, None);
    }
    log.attempted.store(true, Ordering::SeqCst);
    let tainted = super::auto_review::run_tainted(store, state, pending.run).await
        || super::prompt::prior_trace_taint(prior_tool_traces).tainted;
    // The silent turn writes notes first when an attended User-started Run has
    // not read untrusted external tool output, so the summary can count on
    // them. Non-User Runs and Bot handoffs still compact summaries without
    // mutating memory silently. A stop that lands while the turn is in flight
    // ends it, and its notes are not written.
    if !tainted && crate::memory::run_may_mutate_memory(pending.origin, pending.origin_attended) {
        let (conversation, rebuilt_static_bytes) = log
            .flushed_conversation_with_static_bytes(&history, &offered.mcp.prompt_catalog())
            .await;
        let flush_static_bytes = rebuilt_static_bytes.or(static_system_bytes);
        let tombstones = log.removed_memory_tombstones().await;
        let notes = tokio::select! {
            biased;
            _ = cancel.cancelled() => return (history, history_cursors, initial_memory_window, None),
            notes = compactor.flush_with_tombstones(&conversation, &tools, &tombstones, flush_static_bytes) => notes,
        };
        if cancel.is_cancelled() {
            return (history, history_cursors, initial_memory_window, None);
        }
        log.write_flushed_notes_with_tombstones(notes, &tombstones)
            .await;
    }
    // The summary reuses the Run's own system prompt, offered tools, and the
    // Messages before the cut, then appends its instruction. A stop that lands
    // while it is in flight ends it: the Run the User ended gets no compaction.
    let summary = tokio::select! {
        biased;
        _ = cancel.cancelled() => return (history, history_cursors, initial_memory_window, None),
        summary = compactor.summarize(Some(&system), &plan.span, &tools, static_system_bytes) => summary,
    };
    let Some(summary) = summary else {
        return (history, history_cursors, initial_memory_window, None);
    };
    let summary = compactor.bound_summary(summary);
    if cancel.is_cancelled() {
        return (history, history_cursors, initial_memory_window, None);
    }
    let summary = Box::pin(append_compacted_references(
        store,
        state,
        pending.chat.id(),
        plan.thread,
        pending.acting,
        plan.up_to_seq,
        summary,
    ))
    .await;
    if cancel.is_cancelled() {
        return (history, history_cursors, initial_memory_window, None);
    }
    // Post-admission: both Pressure and Overflow refuse a summary that is not
    // strictly smaller than the span it replaces. The total prompt estimate
    // mirrors the pre-run trigger's measurement (system + history + tools),
    // with the replaced span's tokens swapped for the summary's.
    let up_to_at = summary_up_to_at(
        snapshot.messages.iter(),
        snapshot.chat,
        plan.thread,
        plan.up_to_seq,
    );
    if !summary_admits(
        compactor,
        &system,
        history_with_traces.as_deref().unwrap_or(&history),
        &tools,
        &plan.span,
        &summary,
        plan.up_to_seq,
        up_to_at,
    ) {
        return (history, history_cursors, initial_memory_window, None);
    }
    if let Err(error) = log
        .record_compaction(plan.thread, plan.up_to_seq, summary)
        .await
    {
        tracing::warn!(
            target: "neha::store",
            event = "store.fail",
            operation = "record_compaction",
            error_message = scrub_error(&error.to_string()).as_str(),
            "cannot record a compaction"
        );
        return (history, history_cursors, initial_memory_window, None);
    }
    let (mut history, history_cursors, memory_window, compacted_snapshot) = {
        let Ok((snapshot, state_guard)) = load_history_snapshot(store, state, pending.run).await
        else {
            return (history, history_cursors, initial_memory_window, None);
        };
        let history = history_messages_from_snapshot(
            &snapshot,
            &state_guard,
            Some(pending.message),
            &log.parts.prerequisite_evidence,
        );
        let history_cursors =
            crate::run::history_cursors_from_snapshot(&snapshot, Some(pending.message));
        let memory_window = crate::run::history_memory_window(&snapshot, Some(pending.message));
        (history, history_cursors, memory_window, snapshot)
    };
    if let Some(window) = memory_window {
        let updated_memories = store
            .reader()
            .bot_memories(pending.bot.id, true)
            .await
            .unwrap_or_default();
        crate::run::attach_window_memories(
            state,
            pending.bot.id,
            pending.chat.id(),
            pending.acting,
            &updated_memories,
            &history_cursors,
            &mut history,
            window.has_summary,
            window.cutoff_seq,
        );
    }
    (
        history,
        history_cursors,
        memory_window,
        Some(compacted_snapshot),
    )
}

/// Finishes a recovered run whose final answer is already in the record.
///
/// It needs no Computer and no Provider: the Message and the run's end are
/// pure record writes, so an offline machine or a missing key cannot lose an
/// answer the Model already gave.
///
/// The check that no steer waits and the end itself are written under the
/// Bot's gate, the same gate a send takes to record a steer: a Message that
/// lands while the recovery is planning makes this return
/// [`Finished::SteersPending`] instead of ending the Run, so the caller can
/// replan and read it.
#[allow(clippy::too_many_arguments)]
pub async fn finish_recovered_final(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    text: String,
    succeeded: bool,
    usage: neha::usage::Usage,
    record_step: Option<u32>,
    reply_usage: neha::usage::Usage,
    runs: &RunQueue,
    host: &dyn BotHost,
) -> Result<Finished, BotError> {
    // The recovered answer ends a Run whose recorder never ran in this
    // process, so the record rebuilds both taint levels the end persists.
    let taint = super::auto_review::run_taint(store, state, run.id).await;
    let _gate = runs.gate(run.bot).await;
    // The plan was built before the gate: a stop or a steer may have landed
    // since. The record under the gate decides which of the three it is.
    let current = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .runs
        .get(&run.id)
        .cloned();
    let Some(current) = current else {
        return Ok(Finished::Cancelled);
    };
    if current.status != RunStatus::Running {
        runs.clear_active_run(run.bot, run.chat, run.thread_id, run.id, run.subagent);
        if run.subagent.is_none() {
            runs.flush_pending_background_compaction(
                store,
                state,
                host,
                run.bot,
                run.chat,
                run.thread_id,
            )
            .await;
        }
        return Ok(Finished::Cancelled);
    }
    // Match `finish_completion`: both a successful reply and a recovered
    // `EmptyReply` / sentinel failure yield to an incoming steer that arrived
    // before the gate was acquired, so the caller replans and reads the steer.
    let can_finish = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .can_finish_run(run.id);
    if !can_finish {
        // Keep the Bot's execution place: the caller replans and reads
        // the steer at the next request.
        return Ok(Finished::SteersPending);
    }
    if let Some(step) = record_step {
        record_recovered_step(store, state, run.bot, run.acting, run.id, step, reply_usage).await?;
    }
    let usage = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .finished_usage(run.id, Some(usage));
    let summon = if succeeded && run.subagent.is_none() {
        pending_summon_from_state(state, run.id, run.acting)?
    } else {
        None
    };
    let (text, silent) = settle_completion(
        state,
        run.id,
        run.allow_silent,
        text,
        succeeded,
        summon.as_ref().map(|summon| summon.reason.as_str()),
    )?;
    let silent = silent || run.subagent.is_some();
    let reply = if silent {
        None
    } else {
        Some(final_message_draft(
            state, run.chat, run.bot, run.acting, run.id, &text,
        )?)
    };
    let message = reply.as_ref().map(|(id, _)| *id);
    let mut drafts = Vec::new();
    if !silent {
        drafts.push(reply.expect("a non-silent completion has a Message").1);
    }
    if let (Some(summon), Some(message)) = (summon.as_ref(), message) {
        drafts.push(summon_draft(
            run.id,
            run.chat,
            run.thread_id,
            run.bot,
            run.acting,
            message,
            summon,
        )?);
    }
    // An active claim waits for the Subagents its bound Run spawned. The answer
    // is decided once, here under the Bot's gate, because only the host can see
    // both the active child Runs and the finished children still awaiting
    // delivery.
    let subagents_pending = if succeeded {
        super::queue::subagents_pending(state, host, run.id).await?
    } else {
        false
    };
    drafts.push(crate::run::finish_run_with_code(
        run.bot,
        run.acting,
        run.id,
        if succeeded {
            neha_record::state::RunStatus::Succeeded
        } else {
            neha_record::state::RunStatus::Failed
        },
        message,
        usage,
        (!succeeded).then(|| "The Model returned an empty reply.".to_owned()),
        (!succeeded).then_some(RunFailureCode::EmptyReply),
        Some(taint.tainted),
        Some(taint.external),
        subagents_pending,
    ));
    let request = AppendRequest::new(Id::new(), format!("recover-final:{}", run.id), drafts);
    store
        .append(request)
        .await
        .map_err(BotError::from_store_error)?;
    runs.clear_active_run(run.bot, run.chat, run.thread_id, run.id, run.subagent);
    if run.subagent.is_none() {
        runs.flush_pending_background_compaction(
            store,
            state,
            host,
            run.bot,
            run.chat,
            run.thread_id,
        )
        .await;
    }
    Ok(Finished::Completed(Vec::new()))
}

/// Clears the lane's active Run marker and flushes any staged background
/// compaction while holding the Bot's gate so no concurrent Run start or
/// background staging can race the transition.
#[allow(clippy::too_many_arguments)]
async fn release_active_run_and_flush_pending(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    host: &dyn BotHost,
    runs: &RunQueue,
    bot: Id,
    chat: Id,
    thread_id: Option<Id>,
    run: Id,
    subagent: Option<Id>,
) {
    if subagent.is_some() {
        runs.clear_active_run(bot, chat, thread_id, run, subagent);
        return;
    }
    let _gate = runs.gate(bot).await;
    runs.clear_active_run(bot, chat, thread_id, run, None);
    runs.flush_pending_background_compaction(store, state, host, bot, chat, thread_id)
        .await;
}

/// Writes the wait one standing-aside run records.
///
/// The event is the record's bookmark for the resume: it names the run and
/// why it waited, and a takeover request carries the sentence a User reads.
/// No action is recorded for the one the run stood before.
pub async fn record_standing_aside(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    reason: &Yield,
    skipped: &[neha::record::SkippedCall],
) -> Result<(), BotError> {
    let (wait_reason, text) = match reason {
        Yield::Control => (neha::record::RunWaitReason::Control, Value::Null),
        Yield::ControlRequest { reason } => (
            neha::record::RunWaitReason::ControlRequest,
            json!(reason.clone()),
        ),
    };
    // A test pauses here: the move of a Bot whose screen a User holds must
    // not strand the wait it records after that move read the screen.
    #[cfg(any(test, feature = "test-support"))]
    pause_wait_before_record(pending.bot.id).await;
    let mut data = json!({
        "run": pending.run,
        "reason": wait_reason,
        "text": text,
    });
    // The wait parks the reply the run stood aside in: the resume rechecks the
    // screen against the observation the Model decided from.
    data["decision"] = json!(
        state
            .read()
            .ok()
            .and_then(|state| state.run_decision(pending.run))
    );
    // The calls the step skipped before it stood aside resume at their
    // positions, so they are recorded with the wait.
    if !skipped.is_empty() {
        data["skipped"] = json!(skipped);
    }
    let drafts = vec![
        EventDraft::new(EventKind::RunWaiting, Author::Bot(pending.bot.id), data)
            .acting(pending.acting),
    ];
    store
        .append(AppendRequest::new(
            Id::new(),
            format!("run.wait:{}", pending.run),
            drafts,
        ))
        .await
        .map_err(BotError::from_store_error)?;
    Ok(())
}

/// Writes the final events of a run that answered or failed.
#[allow(clippy::too_many_arguments)]
pub async fn finish_completion(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    outcome: RunOutcome,
    runs: &RunQueue,
    host: &dyn BotHost,
    tainted: Option<bool>,
    external_taint: Option<bool>,
) -> Result<Finished, BotError> {
    finish_completion_with_post_hook(
        store,
        state,
        pending,
        outcome,
        runs,
        host,
        tainted,
        external_taint,
        None::<fn(&[Event])>,
    )
    .await
}

/// Writes the final events of a run and, when it completes, runs `on_completed`
/// before releasing the Bot's gate so background pre-compaction is spawned and
/// tracked before any caller that observed `RunFinished` can acquire the gate.
#[allow(clippy::too_many_arguments)]
async fn finish_completion_with_post_hook<F>(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    outcome: RunOutcome,
    runs: &RunQueue,
    host: &dyn BotHost,
    tainted: Option<bool>,
    external_taint: Option<bool>,
    on_completed: Option<F>,
) -> Result<Finished, BotError>
where
    F: FnOnce(&[Event]),
{
    let (text, usage, succeeded, error_code, error) = match outcome {
        RunOutcome::Reply {
            text,
            usage,
            succeeded,
            error_code,
            error,
        } => (text, usage, succeeded, error_code, error),
        RunOutcome::Waiting { .. } | RunOutcome::StandingAside { .. } => {
            runs.clear_active_run(
                pending.bot.id,
                pending.chat.id(),
                pending.thread_id,
                pending.run,
                pending.subagent,
            );
            return Ok(Finished::Waiting);
        }
        RunOutcome::Cancelled => {
            release_active_run_and_flush_pending(
                store,
                state,
                host,
                runs,
                pending.bot.id,
                pending.chat.id(),
                pending.thread_id,
                pending.run,
                pending.subagent,
            )
            .await;
            return Ok(Finished::Cancelled);
        }
        RunOutcome::Draining => {
            runs.clear_active_run(
                pending.bot.id,
                pending.chat.id(),
                pending.thread_id,
                pending.run,
                pending.subagent,
            );
            return Ok(Finished::Draining);
        }
    };
    // The end is recorded under the Bot's gate: a stop that recorded its end
    // first leaves this run nothing to write.
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        runs.clear_active_run(
            pending.bot.id,
            pending.chat.id(),
            pending.thread_id,
            pending.run,
            pending.subagent,
        );
        if pending.subagent.is_none() {
            runs.flush_pending_background_compaction(
                store,
                state,
                host,
                pending.bot.id,
                pending.chat.id(),
                pending.thread_id,
            )
            .await;
        }
        return Ok(Finished::Cancelled);
    }
    // The same guard as recovery: a successful answer (or a pre-steer empty /
    // sentinel reply that raced an incoming steer) may end the Run only once
    // every steer it carried has been read. A steer that landed while the
    // final request was in flight leaves the Run working; the caller starts
    // the next step with it.
    if succeeded || error_code == Some(RunFailureCode::EmptyReply) {
        let can_finish = {
            let state = state.read().map_err(|_| BotError::internal("state lock"))?;
            state.can_finish_run(pending.run)
        };
        if !can_finish {
            // The Run keeps the Bot's execution place: the caller continues
            // the same request loop, and a Message sent while it does must
            // steer this Run rather than queue behind it.
            return Ok(Finished::SteersPending);
        }
    }
    // A Subagent never writes to the Chat: its answer is the parent's data,
    // and the parent decides what the User sees.
    let summon = if succeeded && pending.subagent.is_none() {
        pending_summon_from_state(state, pending.run, pending.acting)?
    } else {
        None
    };
    let (text, silent) = settle_completion(
        state,
        pending.run,
        pending.allow_silent,
        text,
        succeeded,
        summon.as_ref().map(|summon| summon.reason.as_str()),
    )?;
    let silent = silent || pending.subagent.is_some();
    // An active claim waits for the Subagents its bound Run spawned; only the
    // natural end of the Run decides that once under the Bot's gate, and the
    // end record carries it.
    let subagents_pending = if succeeded {
        super::queue::subagents_pending(state, host, pending.run).await?
    } else {
        false
    };
    let drafts = completion_drafts(
        state,
        pending,
        text,
        usage,
        succeeded,
        silent,
        tainted,
        external_taint,
        subagents_pending,
        error_code,
        error,
        summon.as_ref(),
    )?;
    let completion = BotError::append(
        store,
        Id::new(),
        format!("run.finish:{}", pending.run),
        drafts,
        None,
    )
    .await?;
    runs.clear_active_run(
        pending.bot.id,
        pending.chat.id(),
        pending.thread_id,
        pending.run,
        pending.subagent,
    );
    // The lane is idle under the same gate: a background summary staged while
    // this Main-lane Run was active can commit before the next Run reads its
    // history. A finishing Subagent never flushes its parent Main lane.
    if pending.subagent.is_none() {
        runs.flush_pending_background_compaction(
            store,
            state,
            host,
            pending.bot.id,
            pending.chat.id(),
            pending.thread_id,
        )
        .await;
    }
    if let Some(on_completed) = on_completed {
        on_completed(&completion.events);
    }

    Ok(Finished::Completed(completion.events))
}

/// The final text and silence of one successful completion.
///
/// Live completion and recovery both call this, so a Run ends the same way
/// whether or not it stopped between its last reply and its end:
///
/// 1. A failed reply keeps its text and stays audible.
/// 2. A Run that handed work off and read no newer User steer ends silently,
///    before any trailing text can post a duplicate bubble.
/// 3. Otherwise the reply is cleaned: an empty reply, the `NO_REPLY` sentinel,
///    and placeholder punctuation end silently only on a Run admitted for a
///    silent answer. Literal `NO_REPLY` is an internal sentinel and is never
///    posted as a User-visible Message.
fn settle_completion(
    state: neha_record::state::StateRef<'_>,
    run: Id,
    allow_silent: bool,
    text: String,
    succeeded: bool,
    summon_reason: Option<&str>,
) -> Result<(String, bool), BotError> {
    if !succeeded {
        return Ok((text, false));
    }
    let state = state.read().map_err(|_| BotError::internal("state lock"))?;
    if state.run_handed_off_without_later_steer(run) {
        if let Some(reason) = summon_reason {
            return Ok((reason.to_owned(), false));
        }
        return Ok((String::new(), true));
    }
    let may_end_silently = state.run_may_end_silently_with(run, allow_silent);
    // An empty reply or bare internal sentinel has nothing to post: it stays
    // silent only while the record permits silence. Both the live loop and
    // recovery already fail non-silent empty/sentinel replies cleanly; this is
    // the final settlement floor so literal `NO_REPLY` never leaks into Chat.
    if text.trim().is_empty() {
        if let Some(reason) = summon_reason {
            return Ok((reason.to_owned(), false));
        }
        if may_end_silently {
            return Ok((String::new(), true));
        }
        return Err(BotError::invalid_argument(
            "the Model returned an empty reply",
        ));
    }
    match neha_loop::silent::classify_final_reply(&text, may_end_silently) {
        neha_loop::silent::FinalReply::Silent => {
            if let Some(reason) = summon_reason {
                Ok((reason.to_owned(), false))
            } else {
                Ok((String::new(), true))
            }
        }
        neha_loop::silent::FinalReply::Prose(text) => Ok((text, false)),
        neha_loop::silent::FinalReply::Sentinel(_) => {
            if let Some(reason) = summon_reason {
                Ok((reason.to_owned(), false))
            } else {
                Err(BotError::invalid_argument(
                    "the Model returned an empty reply",
                ))
            }
        }
    }
}

/// The soft summon a successful completion attaches to its final Message.
struct PendingSummon {
    kind: Option<neha::record::SummonKind>,
    reason: String,
    users: Vec<Id>,
    tasks: Vec<Id>,
}

pub(crate) const PING_USER_REFUSAL_PREFIX: &str = "ping_user refused:";

/// Rebuilds the summon this Run asked for from its recorded replies and
/// Actions, so a live completion and a recovered completion emit the same
/// SummonAdded event.
fn pending_summon_from_state(
    state: neha_record::state::StateRef<'_>,
    run: Id,
    acting: Id,
) -> Result<Option<PendingSummon>, BotError> {
    let state = state.read().map_err(|_| BotError::internal("state lock"))?;
    let run_view = state
        .runs
        .get(&run)
        .ok_or_else(|| BotError::internal("the Run is missing"))?;
    let mut kind = None;
    let mut reason = String::new();
    let mut users: Vec<Id> = Vec::new();
    let mut explicit_users = false;
    let mut implicit_acting = false;
    if let Some(replies) = state.replies.get(&run) {
        for reply in replies {
            for call in &reply.calls {
                if call.tool != neha_loop::tools::PING_USER || call.refused.is_some() {
                    continue;
                }
                let Ok(neha_loop::tools::Call::Memory(neha_loop::tools::MemoryCall::PingUser {
                    kind: requested_kind,
                    reason: requested_reason,
                    users: requested_users,
                })) = neha_loop::tools::parse(&call.tool, &call.arguments.to_string())
                else {
                    continue;
                };
                let Some(answer) = state.memory_answer(run, reply.step, &call.call) else {
                    continue;
                };
                if answer.starts_with(PING_USER_REFUSAL_PREFIX) {
                    continue;
                }
                kind = Some(requested_kind);
                reason = requested_reason;
                if requested_users.is_empty() {
                    implicit_acting = true;
                } else {
                    explicit_users = true;
                    for user in requested_users {
                        if !users.contains(&user) {
                            users.push(user);
                        }
                    }
                }
            }
        }
    }
    let mut blocked: Vec<(Id, String)> = Vec::new();
    for action in &run_view.actions {
        if action.tool != neha_loop::tools::TASK_SET_STATE
            || action.status != neha::record::ActionStatus::Succeeded
            || action.truncated
        {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&action.output) else {
            continue;
        };
        let Some(task) = value
            .get("task")
            .and_then(serde_json::Value::as_str)
            .and_then(|text| text.parse::<Id>().ok())
        else {
            continue;
        };
        let Some(next) = value.get("state").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if next == "blocked" {
            let blocked_reason = action
                .arguments
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .and_then(|text| {
                    let cleaned = text
                        .chars()
                        .filter(|character| {
                            !character.is_control()
                                && !crate::run::redaction::is_format_control(*character)
                        })
                        .collect::<String>();
                    let cleaned = cleaned.trim();
                    if cleaned.is_empty() {
                        return None;
                    }
                    Some(
                        cleaned
                            .chars()
                            .take(neha::record::MAX_SUMMON_REASON_CHARS)
                            .collect::<String>(),
                    )
                })
                .unwrap_or_else(|| "Waiting for your reply.".to_owned());
            if let Some((_, existing)) = blocked.iter_mut().find(|(id, _)| *id == task) {
                *existing = blocked_reason;
            } else {
                blocked.push((task, blocked_reason));
            }
        } else {
            blocked.retain(|(id, _)| *id != task);
        }
    }
    if kind.is_none() && blocked.is_empty() {
        return Ok(None);
    }
    if reason.is_empty() {
        reason = blocked
            .first()
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| "Waiting for your reply.".to_owned());
    }
    if kind.is_some() {
        if explicit_users {
            if implicit_acting && !users.contains(&acting) {
                users.insert(0, acting);
            }
        } else if blocked.is_empty() && !users.contains(&acting) {
            // With blocked Tasks and no explicit targets, keeping `users`
            // empty lets the audience rule include every Task owner and the
            // acting User; filling only `acting` here would drop the owners.
            users.push(acting);
        }
    }
    users.truncate(neha::record::MAX_SUMMON_TARGETS);
    let tasks = blocked
        .into_iter()
        .map(|(task, _)| task)
        .take(neha::record::MAX_SUMMON_TARGETS)
        .collect();
    Ok(Some(PendingSummon {
        kind,
        reason,
        users,
        tasks,
    }))
}

fn summon_draft(
    run: Id,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
    acting: Id,
    message: Id,
    summon: &PendingSummon,
) -> Result<EventDraft, BotError> {
    let data = neha::record::SummonAdded {
        summon: Id::new(),
        message,
        chat,
        thread,
        bot,
        run,
        acting,
        kind: summon.kind,
        reason: summon.reason.clone(),
        users: summon.users.clone(),
        tasks: summon.tasks.clone(),
    };
    let data = serde_json::to_value(data).map_err(|error| BotError::internal(error.to_string()))?;
    Ok(EventDraft::new(EventKind::SummonAdded, Author::Bot(bot), data).acting(acting))
}

#[allow(clippy::too_many_arguments)]
fn completion_drafts(
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    text: String,
    usage: neha::usage::Usage,
    succeeded: bool,
    silent: bool,
    tainted: Option<bool>,
    external_taint: Option<bool>,
    subagents_pending: bool,
    error_code: Option<RunFailureCode>,
    error: Option<String>,
    summon: Option<&PendingSummon>,
) -> Result<Vec<EventDraft>, BotError> {
    let usage = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .finished_usage(pending.run, Some(usage));
    let status = if succeeded {
        RunStatus::Succeeded
    } else {
        RunStatus::Failed
    };
    let reply = if silent {
        None
    } else {
        Some(final_message_draft(
            state,
            pending.chat.id(),
            pending.bot.id,
            pending.acting,
            pending.run,
            &text,
        )?)
    };
    let reply_id = reply.as_ref().map(|(id, _)| *id);
    let mut drafts = Vec::new();
    if !silent {
        drafts.push(reply.expect("a non-silent completion has a Message").1);
    }
    if let (Some(summon), Some(message)) = (summon, reply_id) {
        drafts.push(summon_draft(
            pending.run,
            pending.chat.id(),
            pending.thread_id,
            pending.bot.id,
            pending.acting,
            message,
            summon,
        )?);
    }
    if !succeeded {
        let live_state = state.read().map_err(|_| BotError::internal("state lock"))?;
        if let Some(live) = live_state.runs.get(&pending.run) {
            drafts.extend(crate::run::drafts::unfinished_action_drafts(
                &live_state,
                live,
            ));
        }
    }
    // A Run that ends in failure leaves no child lane of its Board Task
    drafts.push(crate::run::finish_run_with_code(
        pending.bot.id,
        pending.acting,
        pending.run,
        status,
        reply_id,
        usage,
        (!succeeded).then(|| error.unwrap_or_else(|| text.clone())),
        error_code,
        tainted,
        external_taint,
        subagents_pending,
    ));

    Ok(drafts)
}

/// Constructs the final Bot Message for both live completion and recovery.
fn final_message_draft(
    state: neha_record::state::StateRef<'_>,
    chat: Id,
    bot: Id,
    acting: Id,
    run: Id,
    text: &str,
) -> Result<(Id, EventDraft), BotError> {
    let message = Id::new();
    let (mentions, automation) = {
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        let viewed = state.runs.get(&run);
        let is_automation =
            viewed.is_some_and(|run| run.origin == neha::record::RunOrigin::Automation);
        // Board replies address the Thread's members just like Group replies.
        // The push layer fail-closes on Bot-authored mentions: free-text `@`
        // never triggers a human notification; structured `ping_user` does.
        let mentions = if neha_record::state::StateAccess::is_threaded_container(&*state, chat)
            && !is_automation
        {
            resolve_message_mentions(&state, chat, text)?
        } else {
            Vec::new()
        };
        let automation = viewed.and_then(|run| state.automation_of(run));
        (mentions, automation)
    };
    let draft = MessageDraft::bot_final(bot, acting, chat, message, text.to_owned(), run, mentions)
        .automation(automation)
        .into_draft();
    Ok((message, draft))
}

/// Returns the environment a run's shell uses to reach its Space.
///
/// The token is issued per run and lives only in this process; the environment
/// reaches only the shell action, never a Model request or the record.
/// `space_url` is the origin this Space answers at, when it is bound; the
/// caller owns that Space runtime state.
pub fn bot_environment(
    state: neha_record::state::StateRef<'_>,
    runtime: &SharedRuntime,
    space_url: Option<&str>,
    pending: &PendingRun,
    workers: bool,
    links: &dyn BotLinksPort,
) -> Result<Vec<(String, String)>, BotError> {
    let state = state.read().map_err(|_| BotError::internal("state lock"))?;
    // An SSH Computer runs commands on a host outside the Space. That host
    // never receives the run token, the Space's origin, or the Chat identifier:
    // nothing in its environment could be fenced or removed afterwards.
    if state
        .computers
        .get(&pending.computer)
        .is_some_and(|computer| computer.kind == "ssh")
    {
        return Ok(Vec::new());
    }
    let Some(url) = space_url.map(str::to_owned) else {
        return Ok(Vec::new());
    };
    // The mint answers none for a run that ended between the pump's start and
    // here, so a stopped run never hands its shell a credential.
    let Some(issued) = runtime
        .lock()
        .map_err(|_| BotError::internal("runtime state lock"))?
        .issue_run_token(
            &state,
            pending.bot.id,
            pending.chat.id(),
            pending.run,
            pending.acting,
            pending.subagent,
        )
    else {
        return Ok(Vec::new());
    };
    let token = issued.token;
    // A worker-backed Hosted Computer reaches the Space on the deployment's
    // private network, where the public origin is not what the listener
    // names. The deployment gives both an internal origin and the public Host
    // the guard expects. A Local Computer on the same Space keeps the origin
    // its daemon can reach.
    let kind = state
        .computers
        .get(&pending.computer)
        .map(|computer| computer.kind.clone());
    let worker_hosted = workers && kind.as_deref() == Some("hosted");
    let url = if worker_hosted {
        links.worker_space_url().unwrap_or(url)
    } else if kind.as_deref() == Some("local") {
        // A Local Computer may be on another machine: its daemon reports the
        // origin it reaches, and a shell command must use that origin rather
        // than the Space's own listening address. A process-local Hosted
        // Computer runs inside the Space and never reports an origin.
        links.origin(pending.computer).unwrap_or(url)
    } else {
        url
    };
    let mut environment = vec![
        ("NEHA_BOT_TOKEN".to_owned(), token),
        ("NEHA_SPACE_URL".to_owned(), url),
        ("NEHA_CHAT".to_owned(), pending.chat.id().to_string()),
    ];
    if let Some(host) = links.public_host() {
        environment.push(("NEHA_BOT_HOST".to_owned(), host));
    }

    Ok(environment)
}

/// The write access one run's actions carry to its Computer.
///
/// The access is the one the run pinned when it started, so a change to the
/// Bot's access afterwards applies to the next run. The run's working
/// directory is a write root for that run alone: the owner named it for this
/// work, so the Bot writes there without a grant and without an approval
/// card, and it grants nothing to a later run. Full access adds no directory:
/// the Computer ignores the roots a full-access frame carries.
pub fn run_access(
    access: &neha_record::state::AccessView,
    cwd: Option<&str>,
) -> neha::computer::AccessFrame {
    let mut write_roots = access.grants.clone();
    if !access.full_access
        && access.cwd_writable
        && let Some(cwd) = cwd
    {
        write_roots.push(cwd.to_owned());
    }

    neha::computer::AccessFrame {
        full_access: access.full_access,
        write_roots,
        read_roots: access.read_grants.clone(),
        current_grants: None,
        current_read_grants: None,
    }
}

/// Records the step a recovered final reply belongs to, when the Space
/// stopped between the reply and its step.
#[allow(clippy::too_many_arguments)]
pub async fn record_recovered_step(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    run: Id,
    step: u32,
    usage: neha::usage::Usage,
) -> Result<(), BotError> {
    let already = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .runs
        .get(&run)
        .is_some_and(|view| view.steps.iter().any(|step_view| step_view.index == step));
    if already {
        return Ok(());
    }
    let drafts = vec![
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": step,
                "usage": usage,
                "tool_calls": 0,
            }),
        )
        .acting(acting),
    ];
    store
        .append(AppendRequest::new(
            Id::new(),
            format!("recover-step:{run}:{step}"),
            drafts,
        ))
        .await
        .map_err(BotError::from_store_error)?;
    Ok(())
}

/// Verifies one action that started before the Space stopped.
///
/// Only a write has an effect the Space can check from outside: the file must
/// hold exactly the content the action was asked to write. A missing or
/// different file is unknown, not a failure, because the action may have
/// written and something else changed it later. The Computer's own read error
/// is remote, untrusted text: it may echo a Vault value the Computer already
/// holds, so a failed read reports a fixed value-free answer instead of it.
pub async fn verify_recovered_action<R: neha::computer::ComputerRuntime>(
    runtime: &R,
    action: &neha_record::state::ActionView,
) -> Result<(String, Option<String>), String> {
    let arguments = action.arguments.to_string();
    let parsed = neha_loop::tools::parse(&action.tool, &arguments)
        .map_err(|error| format!("its recorded arguments cannot be read: {error}"))?;
    let neha_loop::tools::Call::Computer(Action::WriteFile { path, content }) = parsed else {
        return Err(format!("a {} action has no verifiable effect", action.tool));
    };
    match runtime.read_bytes(&path).await {
        Ok(bytes) if bytes == content.as_bytes() => Ok((
            format!("the file {path} holds the content the action was asked to write"),
            None,
        )),
        Ok(_) => Err(format!(
            "the file {path} does not hold the content the action was asked to write"
        )),
        // The Computer's answer text is not the record's to trust: it is never
        // echoed to the Model or recorded.
        Err(_) => Err("the file cannot be read".to_owned()),
    }
}

/// The reply one interrupted action that cannot be verified fails its run with.
///
/// The detail is a fixed sentence or a static local message; it never carries
/// the Computer's own error text.
pub fn unrecoverable_action_reply(detail: &str) -> String {
    format!(
        "I stopped while an action was running. Its result is unknown: {detail}. I did not run it again."
    )
}

/// Records the verified result of one action that started before a stop.
#[allow(clippy::too_many_arguments)]
pub async fn record_recovered_action(
    store: &ProjectedStore,
    _state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    action: &neha_record::state::ActionView,
    output: String,
    error: Option<String>,
    status: RecordedActionStatus,
    scrubbed: super::redaction::Scrubbed,
) -> Result<(), BotError> {
    let drafts = vec![
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(pending.bot.id),
            json!({
                "run": pending.run,
                "step": action.step,
                "action": action.id,
                "tool": action.tool,
                "status": status,
                "output": neha::computer::sanitize_nul(scrubbed.text(&output)),
                "truncated": false,
                "omitted_bytes": 0,
                "error": error.map(|error| neha::computer::sanitize_nul(scrubbed.text(&error))),
            }),
        )
        .acting(pending.acting),
    ];
    store
        .append(AppendRequest::new(
            Id::new(),
            format!("recover-action:{}", action.id),
            drafts,
        ))
        .await
        .map_err(BotError::from_store_error)?;
    Ok(())
}

/// Loads the provider-native state a resumed step needs.
pub async fn load_resume_continuation(
    store: &dyn neha_record::store::RecordBackend,
    run: Id,
    resume: &mut Option<Resume>,
) -> Result<(), BotError> {
    let Some(waiting) = resume.as_mut() else {
        return Ok(());
    };
    waiting.continuation = store
        .continuation(run, waiting.step)
        .await
        .map_err(BotError::from_store_error)?;

    Ok(())
}

/// The request boundary a Run continues at after a steer it has not read.
struct SteeredContinuation {
    /// The history replayed up to the step that reads the steer.
    history: Vec<LoopMessage>,
    /// The record cursor of every Chat-history entry in `history`.
    history_cursors: Vec<crate::run::HistoryCursor>,
    /// The step a recovered record continues, when one is mid-flight.
    resume: Option<Resume>,
    /// The next step number.
    start_step: u32,
    /// The usage the recorded steps before `start_step` already billed.
    base_usage: neha::usage::Usage,
}

/// Rebuilds the continuation of a Run that may not end because a steer is
/// waiting.
///
/// The record's final answer is already a completed step, so the plan names
/// the step after it and replays the history before that boundary. A Run that
/// stopped after the answer was recorded returns `Ok(None)`.
#[allow(clippy::too_many_arguments)]
async fn steered_continuation(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    blobs: &dyn BotBlobPort,
    computer: &dyn BotComputerPort,
    pending: &PendingRun,
    mcp: &McpCatalog,
    memory_cutoff_seq: Option<neha::seq::Seq>,
    yielded_run: Option<Id>,
) -> Result<Option<SteeredContinuation>, BotError> {
    let current = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .runs
        .get(&pending.run)
        .cloned();
    let Some(current) = current else {
        return Ok(None);
    };
    if current.status != RunStatus::Running {
        return Ok(None);
    }
    let pictures = replay_pictures(blobs, computer, &current).await;
    let hosted_availability = computer.hosted_computer_availability(state, &current);
    let plan = super::recovery::prepare_recovery_snapshot_with_memory_cutoff(
        store,
        state,
        &current,
        mcp,
        &pictures,
        memory_cutoff_seq,
        yielded_run,
        &pending.allowed_origins,
        hosted_availability,
    )
    .await
    .map_err(BotError::internal)?;
    let RecoveryPlan::Continue(plan) = plan else {
        return Err(BotError::internal(
            "a steered run was not planned to continue",
        ));
    };
    let ContinuePlan {
        next_step,
        history,
        history_cursors,
        resume,
        base_usage,
        unknown,
    } = *plan;
    if unknown.is_some() {
        return Err(BotError::internal(
            "a steered run planned an unknown action",
        ));
    }
    let mut resume = resume;
    load_resume_continuation(store.backend(), pending.run, &mut resume).await?;
    Ok(Some(SteeredContinuation {
        history,
        history_cursors,
        resume,
        start_step: next_step,
        base_usage,
    }))
}

/// The pictures a record's actions name, loaded and verified for a replay.
///
/// An action's picture is a Blob named by its digest, so a replay loads the
/// bytes the record points at and checks what it found: bytes that no longer
/// hash to the recorded SHA-256, or that are not a JPEG this build reads, are
/// skipped. The action's result still replays as its text, as the live path
/// drops a picture it cannot use rather than lose the action.
pub async fn recorded_pictures(
    blobs: &dyn BotBlobPort,
    computer: &dyn BotComputerPort,
    run: &neha_record::state::RunView,
) -> HashMap<String, Picture> {
    let mut pictures = HashMap::new();
    for digest in run
        .actions
        .iter()
        .filter_map(|action| action.image.as_deref())
    {
        if pictures.contains_key(digest) {
            continue;
        }
        if let Ok(bytes) = blobs.get(digest).await
            && let Some(picture) = recorded_picture(digest, bytes, computer).await
        {
            pictures.insert(digest.to_owned(), picture);
        }
    }

    pictures
}

/// Returns the picture one record entry names, when the stored bytes are the
/// ones it names and are a JPEG this build reads.
///
/// A record entry is a digest, never the bytes: a Blob store that answered with
/// different bytes, or with bytes that no longer decode, must not reach the
/// Model as a picture. The action's result is still replayed without it.
async fn recorded_picture(
    digest: &str,
    bytes: Vec<u8>,
    computer: &dyn BotComputerPort,
) -> Option<Picture> {
    if neha::blob::digest(&bytes) != digest {
        return None;
    }

    computer.picture_from_jpeg_off_thread(bytes).await
}

/// Loads the pictures a replay may forward to a run's Model.
///
/// The Model adapter owns the capability check: it receives the same live and
/// replayed pictures, drops pixels for a non-vision Model, and appends the
/// actionable text note to that result. Filtering here would lose the fact
/// that a picture was omitted before the adapter could explain it.
pub async fn replay_pictures(
    blobs: &dyn BotBlobPort,
    computer: &dyn BotComputerPort,
    run: &neha_record::state::RunView,
) -> HashMap<String, Picture> {
    recorded_pictures(blobs, computer, run).await
}

/// Whether one run offers the screen tools.
///
/// A Bot drives an isolated Hosted desktop. Its Model must read images.
///
/// `model` is the Model the run calls, never the Bot's current choice: a
/// change between building the offer and selecting the adapter cannot hand
/// screens to a Model that cannot read one.
pub fn screens_offered_in(
    model: &ModelView,
    computer: &ComputerView,
    links: &dyn BotLinksPort,
) -> bool {
    links.offers_screen(computer.id, &computer.kind) && model.reads_images
}

/// Whether one run offers the Hosted browser semantic tools.
///
/// The semantic browser tools return text, so a Model that cannot read images
/// may use them whenever the Hosted Worker desktop is available. A
/// process-local Hosted Computer has no desktop and offers neither.
pub fn browsers_offered_in(computer: &ComputerView, links: &dyn BotLinksPort) -> bool {
    links.offers_screen(computer.id, &computer.kind)
}

/// The model tool families permitted on this Run's reachable Computers.
///
/// Hosted screen/browser capabilities and `takeover` (`request_control`) come
/// from the Run's Home Computer; `app_tools` (`app_windows`, `app_observe`,
/// `app_act`) is orthogonal and is offered whenever either a Local Home
/// Computer or an eligible granted Local Computer supports app control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenOffer {
    /// Whether the Model reads images and receives Hosted `screenshot`/`screen_act`.
    pub hosted_images: bool,
    /// Whether the Hosted browser semantic tools are offered.
    pub hosted_browser: bool,
    /// Whether Local application-control tools (`app_windows`, `app_observe`, `app_act`)
    /// are offered.
    pub app_tools: bool,
    /// Whether `request_control` (User takeover on the Home Computer's screen) is offered.
    pub takeover: bool,
}

impl ScreenOffer {
    /// No screen, browser, desktop app, or takeover tools offered.
    pub const NONE: Self = Self {
        hosted_images: false,
        hosted_browser: false,
        app_tools: false,
        takeover: false,
    };

    /// Whether this offer exposes any Hosted browser or screen surface
    /// (`hosted-browser` guide scope).
    #[must_use]
    pub const fn has_hosted_surface(self) -> bool {
        self.hosted_images || self.hosted_browser
    }

    /// Whether this offer exposes Local application-control tools
    /// (`computer-use` guide scope).
    #[must_use]
    pub const fn has_app_tools(self) -> bool {
        self.app_tools
    }
}

pub fn screens_offered(
    state: neha_record::state::StateRef<'_>,
    pending: &crate::run::PendingRun,
    links: &dyn BotLinksPort,
) -> ScreenOffer {
    if pending.subagent.is_some() {
        return ScreenOffer::NONE;
    }
    let Ok(state) = state.read() else {
        return ScreenOffer::NONE;
    };
    let mut offer = match state.computers.get(&pending.computer) {
        Some(view) if view.kind == "local" => ScreenOffer {
            hosted_images: false,
            hosted_browser: false,
            app_tools: links.offers_apps(&state, view, pending.acting),
            takeover: pending.bot.owner == pending.acting
                && pending.acting == view.owner
                && neha_record::state::StateAccess::is_solo_owner_container(
                    &*state,
                    pending.chat.id(),
                    pending.acting,
                )
                && (links.supports_local_control(view.id)
                    || links.offers_apps(&state, view, pending.acting)),
        },
        Some(view) => {
            let hosted_images = screens_offered_in(&pending.model, view, links);
            let hosted_browser = browsers_offered_in(view, links);
            ScreenOffer {
                hosted_images,
                hosted_browser,
                app_tools: false,
                takeover: pending.bot.owner == pending.acting && (hosted_images || hosted_browser),
            }
        }
        None => ScreenOffer::NONE,
    };
    // When the RunView is projected (every live Run), the single authority in
    // `computer_access::run_offers_app_tools` covers both Home Local and
    // eligible granted Local Computers; the Local branch above serves as a
    // fallback for minimal unit fixtures without a RunView in `state.runs`.
    if let Some(run) = state.runs.get(&pending.run) {
        offer.app_tools =
            crate::computer_access::run_offers_app_tools(&state, run, &pending.bot, links);
    }
    offer
}

/// The tools a run offers: the built-in ones, a skill's, and a server's.
#[derive(Clone)]
pub struct OfferedTools {
    pub tools: Vec<neha_loop::ToolSpec>,
    pub skills: String,
    pub mcp: ToolCatalog,
    /// Enabled servers whose tools discovery could not read.
    ///
    /// The Model reads their names and fixed reasons so a revoked mailbox
    /// authorization becomes "reconnect it in Plugins", never "I have no such
    /// tool". The list carries no address, header, token, or upstream text.
    pub unavailable_mcps: Vec<UnavailableMcp>,
    /// The screen, browser, desktop app, and takeover tools offered to this Run.
    pub screens: ScreenOffer,
}

/// One enabled MCP server a Run could not use, and the fixed reason why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnavailableMcp {
    /// The server's name, which holds letters, digits, and `-` only.
    pub server_name: String,
    /// `auth_required`, `unreachable`, `failed`, a Computer MCP failure, or a
    /// deployment refusal.
    pub reason: &'static str,
    /// A bounded, single-line Computer MCP failure detail when the Computer
    /// reported one. Space MCP discovery keeps this empty: it carries no
    /// upstream text.
    pub detail: Option<String>,
}

/// Appends the tools a Run loaded before a wait or a restart.
///
/// Each `load_tools` answer records the model-facing or built-in names it
/// loaded, so a resumed Run rebuilds those schemas from the unified catalog
/// before it continues. Answers replay in the order the Model asked for them,
/// a tool the catalog no longer offers is skipped instead of failing the Run,
/// and the tool list grows only at its end.
pub fn restore_loaded_tools(
    state: neha_record::state::StateRef<'_>,
    run: Id,
    mcp: &McpCatalog,
    tools: &mut Vec<neha_loop::ToolSpec>,
) {
    let Ok(state) = state.read() else {
        return;
    };
    // The record keeps each reply's calls in the order the Model wrote them,
    // and a call identifier is the Model's own string: only the reply order
    // reproduces the order the loads appended their schemas in.
    let mut order: std::collections::HashMap<(u32, &str), (usize, usize)> =
        std::collections::HashMap::new();
    // Only the loader's own answer rebuilds schemas: a Memory answer that
    // happens to carry a `loaded` field was written by something else.
    let mut loaded_calls: std::collections::HashSet<(u32, &str)> = std::collections::HashSet::new();
    let mut used_mcp_gateway = false;
    for (reply_index, reply) in state.run_replies(run).iter().enumerate() {
        for (call_index, call) in reply.calls.iter().enumerate() {
            order
                .entry((reply.step, call.call.as_str()))
                .or_insert((reply_index, call_index));
            if call.server.is_none() && neha_loop::tools::is_load_tools(&call.tool) {
                loaded_calls.insert((reply.step, call.call.as_str()));
            }
            if call.model_name.as_deref() == Some(neha_loop::tools::CALL_MCP_TOOL)
                || (call.server.is_none() && neha_loop::tools::is_call_mcp_tool(&call.tool))
            {
                used_mcp_gateway = true;
            }
        }
    }
    let mut answers: Vec<((usize, usize), u32, &str, &str)> = state
        .memory_answers
        .iter()
        .filter(|((answer_run, _, _), _)| *answer_run == run)
        .filter(|((_, step, call), _)| loaded_calls.contains(&(*step, call.as_str())))
        .map(|((_, step, call), answer)| {
            let position = order
                .get(&(*step, call.as_str()))
                .copied()
                .unwrap_or((usize::MAX, 0));
            (position, *step, call.as_str(), answer.as_str())
        })
        .collect();
    answers.sort_by(|left, right| (left.0, left.1, left.2).cmp(&(right.0, right.1, right.2)));
    for (_, _, _, answer) in answers {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(answer) else {
            continue;
        };
        let Some(loaded) = value.get("loaded").and_then(|loaded| loaded.as_array()) else {
            continue;
        };
        let has_inline_definitions = value
            .get("definitions")
            .and_then(|defs| defs.as_array())
            .is_some_and(|defs| !defs.is_empty());
        if has_inline_definitions {
            used_mcp_gateway = true;
        }
        for name in loaded.iter().filter_map(|name| name.as_str()) {
            let spec = if has_inline_definitions {
                match mcp.builtin_spec(name) {
                    Some(spec) => spec,
                    None => continue,
                }
            } else {
                match mcp.resolve(name) {
                    Some(tool) => tool.spec(),
                    None => continue,
                }
            };
            if tools.iter().any(|known| known.name == spec.name) {
                continue;
            }
            tools.push(spec);
        }
    }
    // If this Run loaded deferred MCP definitions or called `call_mcp_tool`
    // before pausing (for example, a cold-started Computer MCP server that is
    // now warm in the link cache, or an MCP catalog that shrank <= 20 tools),
    // ensure `call_mcp_tool` stays in `tools` so the approved call can resume.
    if used_mcp_gateway
        && !tools
            .iter()
            .any(|known| known.name == neha_loop::tools::CALL_MCP_TOOL)
    {
        tools.push(neha_loop::tools::call_mcp_tool_spec());
    }
}

#[cfg(any(test, feature = "test-support"))]
static WAIT_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause after a run stood aside and before its wait is recorded.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_wait_before_record_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    WAIT_PAUSES.arm(bot)
}

#[cfg(any(test, feature = "test-support"))]
static RECOVERED_FINAL_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a pause after a recovered final answer is planned and before its
/// gated end is written.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_recovered_final_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    RECOVERED_FINAL_PAUSES.arm(bot)
}

/// Waits before a recovered final answer's end is written, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
pub async fn pause_recovered_final(bot: Id) {
    RECOVERED_FINAL_PAUSES.hit(&bot).await;
}

/// Waits before a run records its wait, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_wait_before_record(bot: Id) {
    WAIT_PAUSES.hit(&bot).await;
}

/// Finishes a recovered continuation that cannot continue.
///
/// A failure ends the Run even with a pending steer, so `SteersPending` here
/// is an internal inconsistency rather than a reason to keep running.
async fn finish_failed_completion(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    text: String,
    usage: neha::usage::Usage,
    runs: &RunQueue,
    host: &dyn BotHost,
) -> Result<Finished, BotError> {
    // The Run ends before its recorder rebuilt the live flag; the record is the
    // one source that cannot launder a tainted Run.
    let taint = super::auto_review::run_taint(store, state, pending.run).await;
    let error = text.clone();
    match Box::pin(finish_completion(
        store,
        state,
        pending,
        RunOutcome::Reply {
            text,
            usage,
            succeeded: false,
            error_code: Some(RunFailureCode::Interrupted),
            error: Some(error),
        },
        runs,
        host,
        Some(taint.tainted),
        Some(taint.external),
    ))
    .await?
    {
        Finished::SteersPending => Err(BotError::internal(
            "a failed run deferred its end for a steer",
        )),
        finished => Ok(finished),
    }
}

/// The loop's Model seam over the Bot Model port.
struct PortedModel<'a> {
    port: &'a dyn BotModelPort,
    call: &'a PrivateModelCall<'a>,
}

impl neha_loop::Model for PortedModel<'_> {
    fn complete(
        &self,
        request: neha_loop::ModelRequest,
    ) -> impl std::future::Future<Output = Result<neha_loop::ModelReply, neha_loop::ModelFailure>> + Send
    {
        let port = self.port;
        let call = self.call;
        async move {
            if let Some(flag) = &call.visible_text_seen {
                flag.store(false, Ordering::Release);
            }
            port.complete(call, request).await
        }
    }

    fn reset_text_stream(&self) {
        if let Some(flag) = &self.call.visible_text_seen {
            flag.store(false, Ordering::Release);
        }
        if let Some(chat) = self.call.chat {
            self.port.restart_voice_stream(chat, self.call.run);
        }
    }
}

/// Whether this execution needs the full history snapshot to attach its turn.
///
/// Vision capability alone says nothing about attachments. Plain-text turns,
/// including vision-model turns, skip the query; Subagents never inject User
/// attachments through this path.
fn current_turn_needs_snapshot(history: &[LoopMessage], subagent: Option<Id>) -> bool {
    subagent.is_none() && history_has_file_pointer(history)
}

/// Loads the snapshot and resolves replay positions without carrying the Hot
/// State guard into the later blob reads.
async fn load_turn_picture_inputs(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    history: &[LoopMessage],
    pending: &PendingRun,
) -> Option<(neha_record::store::read::HistorySnapshot, Vec<(Id, usize)>)> {
    if !current_turn_needs_snapshot(history, pending.subagent) {
        return None;
    }
    let Ok((snapshot, state)) = load_history_snapshot(store, state, pending.run).await else {
        return None;
    };
    let turn = current_turn_user_indices(&snapshot, &state, pending.message, history);
    Some((snapshot, turn))
}

/// Attaches the trigger and recovered consumed Steers at their real positions.
async fn attach_turn_pictures(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    history: &mut [LoopMessage],
    pending: &PendingRun,
    blobs: &dyn BotBlobPort,
) {
    let Some((snapshot, turn)) = load_turn_picture_inputs(store, state, history, pending).await
    else {
        return;
    };
    attach_current_turn_pictures(history, &snapshot, &turn, pending.model.reads_images, blobs)
        .await;
}

/// Runs the Post-Admission gate over one summary candidate.
///
/// Both Pressure and Overflow refuse a summary that is not strictly smaller
/// than the span it replaces. The total prompt estimate mirrors the trigger's
/// measurement (system + history + tools), with the replaced span's tokens
/// swapped for the summary's.
#[allow(clippy::too_many_arguments)]
fn summary_admits(
    compactor: &Compactor<'_>,
    system: &LoopMessage,
    history: &[LoopMessage],
    tools: &[neha_loop::ToolSpec],
    span: &[LoopMessage],
    summary: &str,
    up_to_seq: neha::seq::Seq,
    up_to_at: Option<neha::time::Timestamp>,
) -> bool {
    let before_span_tokens = estimate_tokens(span, &[]);
    let after_summary_tokens =
        estimate_tokens(&[summary_message(summary, up_to_seq, up_to_at)], &[]);
    let before_total_tokens = estimate_tokens_with_system(Some(system), history, tools);
    let after_total_tokens = before_total_tokens
        .saturating_sub(before_span_tokens)
        .saturating_add(after_summary_tokens);

    compactor.admit_compaction(before_span_tokens, after_summary_tokens, after_total_tokens)
}

/// Everything one background pre-compaction needs after its Run returned.
///
/// The spawned task owns all of this, so it never borrows the Run's recorder,
/// log, or pending inputs.
struct BackgroundCompactionJob {
    run: Id,
    message: Id,
    bot: Id,
    bot_name: String,
    chat: Id,
    thread: Option<Id>,
    acting: Id,
    completion_seq: neha::seq::Seq,
    provider_id: String,
    base_url: String,
    api_key: String,
    model_name: String,
    vendor: Option<String>,
    provider_scope: ProviderScope,
    protocol: ProviderProtocol,
    thinking: Option<Thinking>,
    run_thinking: Option<ThinkingLevel>,
    reads_images: bool,
    context_window: u32,
    model_max_output: u32,
    allow_note_flush: bool,
    cache_key: Option<String>,
    skills: String,
    mcp_catalog: String,
    mcp: McpCatalog,
    unavailable_mcps: Vec<UnavailableMcp>,
    web_tools: Vec<neha_loop::ToolSpec>,
    locale: Option<String>,
    session_time_zone: Option<String>,
    capabilities: PromptCapabilities,
    access: neha_record::state::AccessView,
    cwd: Option<String>,
    meter: Option<Arc<dyn neha_record::billing::UsageMeter>>,
}

/// How one background pre-compaction ended before its lane is settled.
enum BackgroundCompactionResult {
    /// A summary was committed directly or staged for the lane's next idle
    /// moment.
    Done,
    /// Nothing was attempted, or a race made the summary unnecessary.
    Skipped,
    /// The summary failed or was rejected at the given cut.
    Failed(Option<neha::seq::Seq>),
}

/// Starts one background pre-compaction after a successful Main-lane Run when
/// the lane is idle, the Space is open, and a Space-level permit is free.
#[allow(clippy::too_many_arguments)]
fn maybe_spawn_background_compaction(
    deps: &RunDeps,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    offered: &OfferedTools,
    recorder: &RunRecorder<'_, '_>,
    protocol: ProviderProtocol,
    events: &[Event],
    session_time_zone: Option<String>,
) {
    if pending.subagent.is_some() || pending.model.context_limit == 0 {
        return;
    }
    let Some(completion_seq) = events.iter().map(|event| event.seq).max() else {
        return;
    };
    let runs = Arc::clone(&deps.plane.runs);
    if runs.draining() || *runs.stop_changes().borrow() || deps.is_closed() {
        return;
    }
    // The lane must have no queued Run waiting behind this one, so the
    // background summary does not race the next Run's own prompt.
    let lane_idle = state.read().is_ok_and(|state| {
        !state.runs.values().any(|run| {
            run.bot == pending.bot.id
                && run.chat == pending.chat.id()
                && run.subagent.is_none()
                && run.status == RunStatus::Queued
                && state.run_thread_id(run) == pending.thread_id
        })
    });
    if !lane_idle {
        return;
    }
    let Some(guard) =
        runs.begin_background_compaction(pending.bot.id, pending.chat.id(), pending.thread_id)
    else {
        return;
    };
    let meter: Option<Arc<dyn neha_record::billing::UsageMeter>> =
        recorder.meter.as_ref().map(|meter| {
            meter.for_background_compaction() as Arc<dyn neha_record::billing::UsageMeter>
        });
    let job = BackgroundCompactionJob {
        run: pending.run,
        message: pending.message,
        bot: pending.bot.id,
        bot_name: pending.bot.name.clone(),
        chat: pending.chat.id(),
        thread: pending.thread_id,
        acting: pending.acting,
        completion_seq,
        provider_id: pending.provider.id.to_string(),
        base_url: pending.provider.base_url.clone(),
        api_key: pending.api_key.clone(),
        model_name: pending.model.name.clone(),
        vendor: pending
            .provider
            .vendor
            .clone()
            .or_else(|| pending.provider.metadata_vendor.clone()),
        provider_scope: pending.provider.scope,
        protocol,
        thinking: pending.model.thinking.clone(),
        run_thinking: pending.thinking,
        reads_images: pending.model.reads_images,
        context_window: pending.model.context_limit,
        model_max_output: pending.model.max_output,
        allow_note_flush: !recorder.tainted
            && crate::memory::run_may_mutate_memory(pending.origin, pending.origin_attended),
        cache_key: recorder.compactor.cache_key.clone(),
        skills: offered.skills.clone(),
        mcp_catalog: recorder.mcp.prompt_catalog(),
        mcp: recorder.mcp.clone(),
        unavailable_mcps: offered.unavailable_mcps.clone(),
        web_tools: web_offered_tools(pending, &offered.tools),
        locale: pending.locale.clone(),
        session_time_zone,
        capabilities: recorder.log.parts.capabilities,
        access: pending.access.clone(),
        cwd: pending.cwd.clone(),
        meter,
    };
    let handle = tokio::spawn(run_background_compaction(deps.clone(), job, guard));
    runs.track_background_task(handle);
}

/// Runs one background step, returning `None` when the Space stops or begins
/// draining before the step completes.
async fn background_step<F: std::future::Future>(runs: &RunQueue, future: F) -> Option<F::Output> {
    let mut stop = runs.stop_changes();
    let mut drain = runs.drain_changes();
    if *stop.borrow() || *drain.borrow() {
        return None;
    }
    tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => None,
        _ = drain.wait_for(|draining| *draining) => None,
        output = future => Some(output),
    }
}

/// Runs one background pre-compaction and settles its lane slot.
async fn run_background_compaction(
    deps: RunDeps,
    job: BackgroundCompactionJob,
    guard: BackgroundCompactionGuard,
) {
    let runs = Arc::clone(&deps.plane.runs);
    let result = background_step(&runs, background_compaction_inner(&deps, &job)).await;
    match result {
        None | Some(BackgroundCompactionResult::Skipped) => guard.skip(),
        Some(BackgroundCompactionResult::Done) => guard.succeed(),
        Some(BackgroundCompactionResult::Failed(up_to_seq)) => {
            tracing::warn!(
                target: "neha::compaction",
                event = "compaction.background_failed",
                bot = %job.bot,
                chat = %job.chat,
                up_to_seq = up_to_seq.map(|seq| seq.as_i64()),
                "the background pre-compaction failed or was rejected"
            );
            guard.fail(up_to_seq);
        }
    }
}

/// The background pre-compaction body: post-run snapshot, soft-line check,
/// silent notes, summary, post-admission, and a race-free commit.
async fn background_compaction_inner(
    deps: &RunDeps,
    job: &BackgroundCompactionJob,
) -> BackgroundCompactionResult {
    use BackgroundCompactionResult::{Done, Failed, Skipped};

    let store = &deps.plane.store;
    let state = &deps.plane.state;
    let runs = &deps.plane.runs;
    if runs.draining() || deps.is_closed() {
        return Skipped;
    }
    // The lane may have failed this same cut before; do not pay for it again.
    let failed_cut = runs.last_failed_background_up_to(job.bot, job.chat, job.thread);
    let group = state
        .read()
        .is_ok_and(|state| StateAccess::is_threaded_container(&*state, job.chat));
    let request = HistoryRequest::for_post_run_compaction(
        job.run,
        job.chat,
        job.thread,
        group,
        job.bot,
        job.acting,
        job.completion_seq,
    );
    let Ok(mut snapshot) = store.reader().history_snapshot(request).await else {
        return Failed(None);
    };
    // The SQL runs projection does not carry the session time zone and the
    // finished Run already left Hot state; restore the captured zone so every
    // replayed User Message keeps the same timestamp note as the User's Run.
    if let Some(run) = snapshot.runs.get_mut(&job.run) {
        run.session_time_zone = job.session_time_zone.clone();
    }
    let Ok(memories) = store.reader().bot_memories(job.bot, true).await else {
        return Failed(None);
    };
    let system_prompt =
        super::prompt::prompt_parts_for_with_previews_and_memories_and_locale_and_capabilities_for_run_view(
            state,
            &job.bot_name,
            job.bot,
            job.chat,
            snapshot.run(job.run),
            job.acting,
            &job.skills,
            &job.mcp_catalog,
            &job.unavailable_mcps,
            Some(deps.plane.links.as_ref()),
            &memories,
            job.locale.as_deref(),
            job.capabilities,
        );
    let static_system_bytes = system_prompt.static_bytes;
    let system = system_prompt.text;
    let (post_run_history, history_cursors, memory_window) = {
        let Ok(state_guard) = state.read() else {
            return Failed(None);
        };
        let history = history_messages_from_snapshot(
            &snapshot,
            &state_guard,
            Some(job.message),
            &HashMap::new(),
        );
        let cursors = crate::run::history_cursors_from_snapshot(&snapshot, Some(job.message));
        let window = crate::run::history_memory_window(&snapshot, Some(job.message));
        (history, cursors, window)
    };
    let Some(soft_line) = soft_line_threshold(job.context_window, job.model_max_output) else {
        return Skipped;
    };
    let tool_traces = super::prompt::load_post_run_tool_traces(store.backend(), &snapshot).await;
    // The soft line and the summary must see the traces the next prompt would
    // replay; without this, a background summary silently covers Runs whose
    // tool work the loader then excludes by its new cutoff.
    let history_with_traces = if tool_traces.is_empty() {
        None
    } else {
        let Ok(state_guard) = state.read() else {
            return Failed(None);
        };
        let mut projected = post_run_history.clone();
        super::prompt::insert_prior_tool_traces(
            &mut projected,
            &history_cursors,
            memory_window.is_some_and(|window| window.has_summary),
            &snapshot,
            &tool_traces,
            &state_guard,
            &job.mcp,
        );
        Some(projected)
    };
    if estimate_tokens_with_system(
        Some(&LoopMessage::system(system.clone())),
        history_with_traces.as_deref().unwrap_or(&post_run_history),
        &job.web_tools,
    ) < soft_line
    {
        return Skipped;
    }
    let prior_after = snapshot
        .compactions
        .iter()
        .find(|view| {
            view.bot == job.bot && view.thread == job.thread && view.up_to_seq < snapshot.cutoff
        })
        .map(|view| crate::run::journal::compaction_reply_anchor(view, snapshot.cutoff));
    let bot_replied = match prior_after {
        None => true,
        Some(seq) => store
            .reader()
            .bot_replied_since(BotReplyQuery {
                chat: job.chat,
                thread: job.thread,
                after: seq,
                upto: snapshot.cutoff,
            })
            .await
            .unwrap_or(false),
    };
    let retain = retain_tokens(job.context_window, job.model_max_output).unwrap_or(0);
    let plan = {
        let Ok(state_guard) = state.read() else {
            return Failed(None);
        };
        compaction_span_from_snapshot(
            &snapshot,
            &state_guard,
            Some(job.message),
            bot_replied,
            retain,
            &tool_traces,
            &job.mcp,
        )
    };
    let Some(mut plan) = plan else {
        return Skipped;
    };
    if failed_cut == Some(plan.up_to_seq) {
        return Skipped;
    }
    // A Bot or Conversation deleted while the Run finished has nothing to
    // compact or remember.
    let alive = state.read().is_ok_and(|state| {
        state.bots.contains_key(&job.bot)
            && StateAccess::container_kind(&*state, job.chat).is_some()
    });
    if !alive {
        return Skipped;
    }
    if !matches!(
        super::queue::compaction_accounts_active(
            state,
            deps.plane.host.as_ref(),
            job.bot,
            job.acting,
        )
        .await,
        Ok(true)
    ) {
        return Skipped;
    }
    // Annotate stopped Messages and cover the traces whose anchor falls
    // inside the span this summary replaces. Traces anchored after the cut
    // stay for the next prompt, so a Run is never both summarized and replayed.
    let stopped_message_seqs =
        super::prompt::load_stopped_message_seqs(store.backend(), &snapshot, None).await;
    {
        let Ok(state_guard) = state.read() else {
            return Failed(None);
        };
        super::prompt::attach_span_prior_traces(
            &mut plan.span,
            &history_cursors,
            memory_window.is_some_and(|window| window.has_summary),
            &snapshot,
            plan.up_to_seq,
            &stopped_message_seqs,
            &tool_traces,
            &state_guard,
            &job.mcp,
        );
    }

    let compactor = Compactor {
        model_port: deps.model.as_ref(),
        run: job.run,
        base_url: job.base_url.clone(),
        api_key: job.api_key.clone(),
        model: job.model_name.clone(),
        provider: job.provider_id.clone(),
        vendor: job.vendor.clone(),
        provider_scope: job.provider_scope,
        protocol: job.protocol,
        thinking: job.thinking.clone(),
        run_thinking: job.run_thinking,
        reads_images: job.reads_images,
        context_window: job.context_window,
        model_max_output: job.model_max_output,
        budget: None,
        meter: job.meter.clone(),
        cache_key: job.cache_key.clone(),
        on_rate_limit: None,
        overflow_attempted: false,
    };
    // A scope-only Run log lets the silent note turn reuse the exact prompt,
    // tombstone, and membership helpers a foreground compaction uses. The
    // note events themselves go through `plan_flushed_note` and a direct
    // append, because a completed Run is no longer active and `RunLog::append`
    // would refuse them.
    let log = RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot: job.bot,
        acting: job.acting,
        run: job.run,
        chat: job.chat,
        cwd: job.cwd.clone(),
        access: job.access.clone(),
        cards: Arc::new(std::sync::Mutex::new(HashMap::new())),
        card_locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
        attempted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: job.bot_name.clone(),
            bot: job.bot,
            chat: job.chat,
            run: job.run,
            acting: job.acting,
            skills: job.skills.clone(),
            unavailable_mcps: job.unavailable_mcps.clone(),
            prerequisite_evidence: HashMap::new(),
            capabilities: job.capabilities,
            runtime: Arc::clone(&deps.plane.runtime),
        },
        history_cursors: Vec::new(),
    };
    if job.allow_note_flush {
        // Reuse the exact system prompt already built from the snapshot and
        // job locale instead of rebuilding it from Hot state, which has
        // already evicted this finished Run.
        let mut conversation = Vec::with_capacity(post_run_history.len() + 1);
        conversation.push(LoopMessage::system(system.clone()));
        conversation.extend(post_run_history.iter().cloned());
        let tombstones = log.removed_memory_tombstones().await;
        let notes = compactor
            .flush_with_tombstones(
                &conversation,
                &job.web_tools,
                &tombstones,
                static_system_bytes,
            )
            .await;
        if !matches!(
            super::queue::compaction_accounts_active(
                state,
                deps.plane.host.as_ref(),
                job.bot,
                job.acting,
            )
            .await,
            Ok(true)
        ) {
            return Skipped;
        }
        let blocked: std::collections::HashSet<String> = tombstones
            .iter()
            .map(|text| neha::memory::normalize_memory_match_key(text))
            .filter(|text| !text.is_empty())
            .collect();
        for note in notes {
            if !blocked.is_empty()
                && blocked.contains(&neha::memory::normalize_memory_match_key(&note.text))
            {
                continue;
            }
            let planned = match plan_flushed_note(
                &deps.plane.locks,
                store,
                state,
                job.bot,
                job.acting,
                job.chat,
                job.run,
                &note,
            )
            .await
            {
                Err(()) => break,
                Ok(None) => continue,
                Ok(Some(planned)) => planned,
            };
            let (_write, draft) = planned;
            // The approvals lock is held across the Bot gate, the same
            // order a foreground memory write takes. Unlike a live Run's
            // append, this path checks draining and liveness instead of
            // Run activity.
            let _gate = runs.gate(job.bot).await;
            if runs.draining() || deps.is_closed() {
                return Skipped;
            }
            let alive = state.read().is_ok_and(|state| {
                state.bots.contains_key(&job.bot)
                    && StateAccess::container_kind(&*state, job.chat).is_some()
            });
            if !alive {
                return Skipped;
            }
            let command = Id::new();
            if let Err(error) = store
                .append(AppendRequest::new(
                    command,
                    format!("run.record:{command}"),
                    vec![draft],
                ))
                .await
            {
                tracing::warn!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "record_compaction_note",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "cannot record a compaction note"
                );
                break;
            }
        }
    }
    let system_message = LoopMessage::system(system);
    let summary = match compactor
        .summarize_outcome(
            Some(&system_message),
            &plan.span,
            &job.web_tools,
            static_system_bytes,
        )
        .await
    {
        crate::run::journal::SummaryOutcome::Produced(summary) => summary,
        crate::run::journal::SummaryOutcome::SkippedLowBudget => return Skipped,
        crate::run::journal::SummaryOutcome::Failed => {
            return Failed(Some(plan.up_to_seq));
        }
    };
    let summary = compactor.bound_summary(summary);
    let summary = append_compacted_references(
        store,
        state,
        job.chat,
        plan.thread,
        job.acting,
        plan.up_to_seq,
        summary,
    )
    .await;
    let up_to_at = summary_up_to_at(
        snapshot.messages.iter(),
        job.chat,
        plan.thread,
        plan.up_to_seq,
    );
    if !summary_admits(
        &compactor,
        &system_message,
        history_with_traces.as_deref().unwrap_or(&post_run_history),
        &job.web_tools,
        &plan.span,
        &summary,
        plan.up_to_seq,
        up_to_at,
    ) {
        return Failed(Some(plan.up_to_seq));
    }
    let up_to_seq = plan.up_to_seq;
    let prepared = PreparedCompaction {
        chat: job.chat,
        thread: plan.thread,
        bot: job.bot,
        acting: job.acting,
        up_to_seq,
        summary,
    };
    // The foreground lane may have received a new message while the summary
    // ran. Commit under the Bot's gate so a started Run is either seen (the
    // summary is staged until it ends) or cannot start before the commit.
    let _gate = runs.gate(job.bot).await;
    if runs.draining() || deps.is_closed() {
        return Skipped;
    }
    if !matches!(
        super::queue::compaction_accounts_active(
            state,
            deps.plane.host.as_ref(),
            job.bot,
            job.acting,
        )
        .await,
        Ok(true)
    ) {
        return Skipped;
    }
    let lane_busy = match state.read() {
        Ok(guard) => runs.main_lane_busy(&guard, job.bot, job.chat, job.thread),
        Err(_) => return Skipped,
    };
    if lane_busy {
        runs.store_pending_background_compaction(job.bot, job.chat, job.thread, prepared);
        return Done;
    }
    match store
        .reader()
        .compaction(job.chat, prepared.thread, job.bot)
        .await
    {
        Ok(Some(latest)) if latest.up_to_seq >= prepared.up_to_seq => return Done,
        Ok(_) => {}
        // A transient read failure must not throw away a summary the Model
        // already produced: stage it for the next idle flush to check again.
        Err(_) => {
            runs.store_pending_background_compaction(job.bot, job.chat, job.thread, prepared);
            return Done;
        }
    }
    let Ok(data) = serde_json::to_value(Compacted {
        chat: prepared.chat,
        thread: prepared.thread,
        bot: prepared.bot,
        up_to_seq: prepared.up_to_seq,
        summary: neha::computer::sanitize_nul(prepared.summary),
    }) else {
        return Skipped;
    };
    let command = Id::new();
    let draft = EventDraft::new(EventKind::ChatCompacted, Author::Bot(prepared.bot), data)
        .acting(prepared.acting);
    if let Err(error) = store
        .append(AppendRequest::new(
            command,
            format!("run.record:{command}"),
            vec![draft],
        ))
        .await
    {
        tracing::warn!(
            target: "neha::store",
            event = "store.fail",
            operation = "record_background_compaction",
            error_message = scrub_error(&error.to_string()).as_str(),
            "cannot record a background compaction"
        );
        return Failed(Some(up_to_seq));
    }

    Done
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_run<R: RunActionRuntime>(
    execution: RunExecution<'_, R>,
) -> Result<Finished, BotError> {
    let RunExecution {
        store,
        state,
        model,
        events: _events,
        blobs,
        computer,
        pending,
        mut history,
        mut continuation,
        mut resume,
        mut base_usage,
        recovery,
        offered,
        runs,
        deps,
        mut log,
        reasoning_redactor,
        runtime,
        provider_protocol,
        meter,
        yielded_run,
    } = execution;
    // The stop command records the Run's end and then signals this channel:
    // the Model guard and the loop select below observe it, so an in-flight
    // request or Action aborts instead of holding the Bot's lane.
    let (_cancel_hold, mut cancel) = runs.hold_cancel(pending.run);
    // Capture the Run's time zone while it is still in Hot state: a finished
    // Run leaves Hot on its terminal event, and the background pre-compaction
    // needs it to render the same history time notes as this Run.
    let background_session_time_zone = state.read().ok().and_then(|state| {
        state
            .runs
            .get(&pending.run)
            .and_then(|run| run.session_time_zone.clone())
    });
    // The prompt history the recorder must name: a recovery plan below may
    // replace the initial history, so track its cursors until the recorder is
    // built.
    let mut history_cursors = log.history_cursors.clone();
    let mut start_step = None;
    'recovery: {
        if let Some((next_step, unknown)) = recovery {
            start_step = Some(next_step);
            if let Some(action) = unknown {
                match verify_recovered_action(&runtime, &action).await {
                    Ok((output, error)) => {
                        // The recovered output may repeat a Vault value, so it is
                        // scrubbed with the entries that apply now. If the selection
                        // cannot be read it cannot be scrubbed: the action records
                        // a value-free failure instead of the unscrubbed output.
                        match runtime.recovered_action_values().await {
                            Ok(values) => {
                                record_recovered_action(
                                    store,
                                    state,
                                    &pending,
                                    &action,
                                    output,
                                    error,
                                    RecordedActionStatus::Succeeded,
                                    runtime.scrubbed(&values),
                                )
                                .await?;
                            }
                            Err(refusal) => {
                                record_recovered_action(
                                    store,
                                    state,
                                    &pending,
                                    &action,
                                    String::new(),
                                    Some(refusal),
                                    RecordedActionStatus::Failed,
                                    runtime.scrubbed(&[]),
                                )
                                .await?;
                            }
                        }
                        let current = state
                            .read()
                            .map_err(|_| BotError::internal("state lock"))?
                            .runs
                            .get(&pending.run)
                            .cloned()
                            .ok_or_else(|| BotError::internal("the run is gone"))?;
                        let pictures = replay_pictures(blobs, computer, &current).await;
                        let hosted_availability =
                            computer.hosted_computer_availability(state, &current);
                        match super::recovery::prepare_recovery_snapshot_with_memory_cutoff(
                            store,
                            state,
                            &current,
                            &offered.mcp,
                            &pictures,
                            log.parts.capabilities.memory_cutoff_seq,
                            yielded_run,
                            &pending.allowed_origins,
                            hosted_availability,
                        )
                        .await
                        {
                            Ok(RecoveryPlan::Continue(plan)) if plan.unknown.is_none() => {
                                let ContinuePlan {
                                    next_step,
                                    history: replay,
                                    history_cursors: replay_cursors,
                                    resume: mut replay_resume,
                                    base_usage: replay_usage,
                                    ..
                                } = *plan;
                                // The target step's state is authoritative; never
                                // fall back to the previous completed step here.
                                continuation = None;
                                load_resume_continuation(
                                    store.backend(),
                                    pending.run,
                                    &mut replay_resume,
                                )
                                .await?;
                                start_step = Some(next_step);
                                history = replay;
                                history_cursors = replay_cursors;
                                resume = replay_resume;
                                base_usage = replay_usage;
                            }
                            Ok(RecoveryPlan::Final {
                                text,
                                succeeded,
                                usage,
                                record_step,
                                reply_usage,
                            }) => {
                                // The same gated end the plain recovery path uses:
                                // a steer that landed after planning continues the
                                // Run instead of being lost before its end.
                                match finish_recovered_final(
                                    store,
                                    state,
                                    &current,
                                    text,
                                    succeeded,
                                    usage,
                                    record_step,
                                    reply_usage,
                                    runs,
                                    log.host(),
                                )
                                .await?
                                {
                                    Finished::SteersPending => {
                                        let Some(next) = steered_continuation(
                                            store,
                                            state,
                                            blobs,
                                            computer,
                                            &pending,
                                            &offered.mcp,
                                            log.parts.capabilities.memory_cutoff_seq,
                                            yielded_run,
                                        )
                                        .await?
                                        else {
                                            return Ok(Finished::Cancelled);
                                        };
                                        continuation = None;
                                        history = next.history;
                                        history_cursors = next.history_cursors;
                                        resume = next.resume;
                                        start_step = Some(next.start_step);
                                        base_usage = next.base_usage;
                                        break 'recovery;
                                    }
                                    finished => return Ok(finished),
                                }
                            }
                            Ok(RecoveryPlan::Continue(_)) => {
                                let usage = known_usage(state, pending.run);
                                return finish_failed_completion(
                                store,
                                state,
                                &pending,
                                "I could not continue after the interruption: another action's result is unknown.".to_owned(),
                                usage,
                                runs,
                                log.host(),
                            )
                            .await;
                            }
                            Err(error) => {
                                let usage = known_usage(state, pending.run);
                                return finish_failed_completion(
                                    store,
                                    state,
                                    &pending,
                                    format!("I could not continue after the interruption: {error}"),
                                    usage,
                                    runs,
                                    log.host(),
                                )
                                .await;
                            }
                        }
                    }
                    Err(detail) => {
                        let usage = known_usage(state, pending.run);
                        return finish_failed_completion(
                            store,
                            state,
                            &pending,
                            unrecoverable_action_reply(&detail),
                            usage,
                            runs,
                            log.host(),
                        )
                        .await;
                    }
                }
            }
        }
    }
    // The latest User turn's pictures reach a vision Model directly, and a
    // non-vision Model gets one note instead of pixels. The record snapshot
    // decides which Messages own the turn, and the history was built from the
    // same snapshot, so the hidden summary and any trigger prompt keep the
    // indices aligned. A text-only turn without a File pointer skips the
    // snapshot read.
    attach_turn_pictures(store, state, &mut history, &pending, blobs).await;
    log.history_cursors = history_cursors;
    let protocol = provider_protocol(&pending.provider)?;
    let provider_id = pending.provider.id.to_string();
    let cache_key = cache_key_for_run(state, pending.run);
    if pending.subagent.is_some() {
        runs.track_subagent_provider(pending.bot.id, pending.run, &provider_id);
    }
    let on_rate_limit: Option<Arc<dyn Fn() + Send + Sync>> = pending.subagent.map(|_| {
        let runs = Arc::clone(&deps.plane.runs);
        let state = deps.plane.state.clone();
        let automation = Arc::clone(&deps.plane.automation);
        let provider = provider_id.clone();
        Arc::new(move || {
            let cap = state
                .read()
                .ok()
                .map(|state| automation.effective_limits(&state).max_concurrent_subagents as usize)
                .unwrap_or(neha::config::DEFAULT_MAX_CONCURRENT_SUBAGENTS as usize);
            runs.note_provider_rate_limit(&provider, cap);
        }) as Arc<dyn Fn() + Send + Sync>
    });
    let on_first_stream_delta: Option<Arc<dyn Fn() + Send + Sync>> = pending.subagent.map(|_| {
        let runs = Arc::clone(&deps.plane.runs);
        let run = pending.run;
        Arc::new(move || runs.note_subagent_first_delta(run)) as Arc<dyn Fn() + Send + Sync>
    });
    let cancel_flag = cancel.clone();
    // Only the stop aborts an in-flight Provider request promptly. The Run's
    // wall-clock and Action budgets stay on the attempt-boundary guard, so a
    // streaming reply stops at its next safe point rather than mid-request.
    let abort_flag = cancel.clone();
    let abort = || {
        if abort_flag.is_cancelled() {
            Err("the Run was stopped".to_owned())
        } else {
            Ok(())
        }
    };
    let automation_derived =
        super::journal::resolve_subagent_automation_derived(store, state, pending.run).await;
    let budget = || {
        // The acting User stopped this Run: a Model attempt or retry starts
        // nothing more; an attempt in flight observes the abort guard.
        if cancel_flag.is_cancelled() {
            return Err("the Run was stopped".to_owned());
        }
        // The Pod is handing this Run to a new owner: no Provider attempt
        // starts or retries here. The loop reports the refusal as a clean
        // drain stop, so this guard never ends the Run.
        if log.pod_draining() {
            return Err("the Pod is draining".to_owned());
        }
        // Hosted Compute draining refuses Computer tools, not the Model. A
        // textual step keeps its run alive; the next tool answers the refusal.
        match log.budget_exceeded_with(automation_derived) {
            Some(budget) => Err(budget.message()),
            None if log.is_closed() => Err("the Space is closed".to_owned()),
            None => Ok(()),
        }
    };
    let (step_meter, compaction_meter, review_meter) = match meter {
        Some(meter) => {
            let compaction: Arc<dyn neha_record::billing::UsageMeter> = meter.for_compaction();
            let step: Arc<dyn neha_record::billing::UsageMeter> = meter.clone();
            (Some(step), Some(compaction), Some(meter))
        }
        None => (None, None, None),
    };
    let visible_text_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let step_call = PrivateModelCall {
        run: pending.run,
        chat: Some(pending.chat.id()),
        base_url: &pending.provider.base_url,
        api_key: &pending.api_key,
        model: &pending.model.name,
        provider: &provider_id,
        vendor: pending
            .provider
            .vendor
            .as_deref()
            .or(pending.provider.metadata_vendor.as_deref()),
        provider_scope: pending.provider.scope,
        protocol,
        thinking: pending.model.thinking.clone(),
        reads_images: pending.model.reads_images,
        cache_key: cache_key.clone(),
        budget: Some(&budget),
        abort: Some(&abort),
        abort_watch: Some(cancel.watch()),
        visible_text_seen: Some(Arc::clone(&visible_text_seen)),
        on_rate_limit: on_rate_limit.clone(),
        on_first_stream_delta: on_first_stream_delta.clone(),
        meter: step_meter,
    };
    let space_model = PortedModel {
        port: model,
        call: &step_call,
    };
    let mut compactor = Compactor::new(model, &pending, provider_protocol(&pending.provider)?)
        .with_budget_guard(&budget)
        .with_cache_key(cache_key);
    if let Some(meter) = compaction_meter {
        compactor = compactor.with_usage_meter(meter);
    }
    if let Some(on_rate_limit) = &on_rate_limit {
        compactor = compactor.with_rate_limit_sink(Arc::clone(on_rate_limit));
    }
    // A resumed Run rebuilds its taint from the record, so a restart cannot
    // launder a Run that already read untrusted text.
    let taint = super::auto_review::run_taint(store, state, pending.run).await;
    let created_bots = state
        .read()
        .ok()
        .and_then(|state| {
            state
                .runs
                .get(&pending.run)
                .map(super::journal::created_bots_in_run)
        })
        .unwrap_or_default();
    let initial_task_seq = super::prompt::load_thread_task(store.backend(), state, pending.run)
        .await
        .map(|task| task.changed_seq);
    let mut recorder = RunRecorder {
        log: log.clone(),
        model_name: pending.model.name.clone(),
        thinking_level: pending.thinking,
        reasoning_redactor: Some(reasoning_redactor),
        call_index: CallIndex::default(),
        mcp: offered.mcp.clone(),
        identities: HashMap::new(),
        created_bots,
        pending_control_request: None,
        recorded_control_request_wait: false,
        compactor,
        trusted_mcp: TrustedMcp::default(),
        meter: review_meter,
        tainted: taint.tainted,
        external_taint: taint.external,
        instruction: InstructionState::default(),
        web_search: Some(RunWebSearchRefresh {
            provider: pending.provider.clone(),
            model: pending.model.clone(),
            chat: pending.chat.id(),
            acting: pending.acting,
        }),
        visible_text_seen,
        steer_preempt_debounce: crate::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
        task_reminder: super::prompt::TaskReminderState::new(
            super::prompt::TASK_REMINDER_INTERVAL_STEPS,
            initial_task_seq,
        ),
    };
    // The Space's web routing decided which built-in web tools this Run may
    // call; only those stay in the Run's tool table. The catalog behind the
    // table is untouched, so a loaded-tools replay still resolves them.
    let tools = web_offered_tools(&pending, &offered.tools);
    // A run that resumes after a User held its screen observes the screen
    // before it acts: the coordinates of the reply it stood in changed while
    // the User held the keyboard and mouse.
    let observe_before_input = state
        .read()
        .is_ok_and(|state| state.is_handoff_resume(pending.run));
    let allow_silent = pending.allow_silent;
    let long_run_checkpoint = if pending.subagent.is_some() || pending.origin == RunOrigin::Subagent
    {
        LongRunCheckpoint::Subagent
    } else if pending.origin == RunOrigin::Automation {
        let can_background = state.read().is_ok_and(|state| {
            state.runs.get(&pending.run).is_some_and(|run| {
                state.local_trust_tier(run) == neha_record::state::LocalTrustTier::OwnerSchedule
            })
        });
        if can_background {
            LongRunCheckpoint::Interactive
        } else {
            LongRunCheckpoint::NoBackground
        }
    } else {
        LongRunCheckpoint::Interactive
    };
    // A successful answer that raced a steer does not end the Run: the answer
    // is already a recorded step, so the next step replays it and reads the
    // Message. The loop repeats until a finish writes the Run's end or the
    // Run stops waiting.
    loop {
        // A continuation after a steer replans from the Run's original offer,
        // so it re-adds the schemas the Run already loaded. Appending them in
        // recorded order keeps the tool prefix stable across the restart.
        let mut request_tools = tools.clone();
        restore_loaded_tools(state, pending.run, &recorder.mcp, &mut request_tools);
        // The instruction was frozen when the Run started; the steps of one
        // Run share it byte for byte until a compaction replaces it.
        let instruction = recorder.start_instruction().await;
        let static_system_bytes = recorder.static_system_bytes();
        let mut request = RunRequest::new(
            instruction,
            std::mem::take(&mut history),
            pending.model.max_output,
        )
        .with_static_system_bytes(static_system_bytes)
        .with_max_output_stated(pending.model.max_output_stated())
        .with_context_window(pending.model.context_limit)
        .with_tools(request_tools)
        .with_thinking(pending.thinking)
        .with_observe_before_input(observe_before_input)
        .with_allow_silent(allow_silent)
        // A Thread may already have a visible answer from a tool.
        .with_allow_empty(pending.chat.is_threaded())
        .with_reads_images(pending.model.reads_images)
        .with_native_web_search(pending.web_search.native_web_search)
        .with_long_run_checkpoint(long_run_checkpoint)
        .with_continuation(continuation.take());
        if let Some(resume) = resume.take() {
            // A resumed step's calls come from the record; the loop continues
            // at the call after the approved one.
            recorder.call_index.remember(resume.step, &resume.calls);
            request = request.with_resume(resume);
        } else if let Some(step) = start_step.take() {
            request = request.with_start_step(step);
        }
        // The loop's future is large in a debug build. Boxing it keeps the
        // worker's stack for the resumed Run, not for one await point.
        // Drop `loop_future` (which may hold `runs.gate(bot)` across an await
        // inside `RunLog`) before awaiting `release_active_run_and_flush_pending`
        // so cancellation can never self-deadlock on the Bot's gate.
        let loop_result = {
            let mut loop_future = Box::pin(neha_loop::run(
                &runtime,
                &space_model,
                &mut recorder,
                request,
            ));
            tokio::select! {
                biased;
                outcome = loop_future.as_mut() => Some(outcome),
                // A stop that landed while a Model request or Action waited
                // already recorded this Run's end and every unfinished Action;
                // drop the loop as it stands instead of waiting for a timeout.
                _ = cancel.cancelled() => None,
            }
        };
        let Some(loop_result) = loop_result else {
            release_active_run_and_flush_pending(
                store,
                state,
                deps.plane.host.as_ref(),
                runs,
                pending.bot.id,
                pending.chat.id(),
                pending.thread_id,
                pending.run,
                pending.subagent,
            )
            .await;
            return Ok(Finished::Cancelled);
        };
        let outcome = match loop_result {
            Ok(RunOutcome::Waiting { .. }) => {
                // The approval request is the record's bookmark; the run
                // finishes after the acting User answers.
                runs.clear_active_run(
                    pending.bot.id,
                    pending.chat.id(),
                    pending.thread_id,
                    pending.run,
                    pending.subagent,
                );
                return Ok(Finished::Waiting);
            }
            // The stop command already recorded the end; the loop wrote
            // nothing after it.
            Ok(RunOutcome::Cancelled) => {
                release_active_run_and_flush_pending(
                    store,
                    state,
                    deps.plane.host.as_ref(),
                    runs,
                    pending.bot.id,
                    pending.chat.id(),
                    pending.thread_id,
                    pending.run,
                    pending.subagent,
                )
                .await;
                return Ok(Finished::Cancelled);
            }
            // The Pod is draining: the Model attempt or Action that already
            // ran stays in the record, nothing else starts, and the Run keeps
            // Running for its new owner instead of failing here.
            Ok(RunOutcome::Draining) => {
                runs.clear_active_run(
                    pending.bot.id,
                    pending.chat.id(),
                    pending.thread_id,
                    pending.run,
                    pending.subagent,
                );
                return Ok(Finished::Draining);
            }
            Ok(RunOutcome::StandingAside { reason, skipped }) => {
                // The run's step is recorded as far as it got: the action it
                // stood before has no record, so the resume meets it as new
                // work. A takeover request's wait was committed with the
                // served result; a wait for control names no request and is
                // recorded here, with the calls the step already skipped, so
                // the resume reads them at their call positions.
                if !recorder.recorded_control_request_wait {
                    record_standing_aside(store, state, &pending, &reason, &skipped).await?;
                }
                runs.clear_active_run(
                    pending.bot.id,
                    pending.chat.id(),
                    pending.thread_id,
                    pending.run,
                    pending.subagent,
                );
                return Ok(Finished::Waiting);
            }
            Ok(RunOutcome::Reply {
                text,
                usage,
                succeeded,
                error_code,
                error,
            }) => RunOutcome::Reply {
                text,
                usage: usage + base_usage,
                succeeded,
                error_code,
                error,
            },
            // An append the stop overtook reports the same thing as the
            // check.
            Err(LoopError::Cancelled) => {
                release_active_run_and_flush_pending(
                    store,
                    state,
                    deps.plane.host.as_ref(),
                    runs,
                    pending.bot.id,
                    pending.chat.id(),
                    pending.thread_id,
                    pending.run,
                    pending.subagent,
                )
                .await;
                return Ok(Finished::Cancelled);
            }
            // An approval path (Auto review or a first-use claim) saw the Pod
            // draining before the Action started: nothing was recorded, and
            // the Run stays resumable for its new owner.
            Err(LoopError::Draining) => {
                runs.clear_active_run(
                    pending.bot.id,
                    pending.chat.id(),
                    pending.thread_id,
                    pending.run,
                    pending.subagent,
                );
                return Ok(Finished::Draining);
            }
            Err(error) => RunOutcome::Reply {
                text: format!("I could not finish the run: {error}"),
                usage: known_usage(state, pending.run),
                succeeded: false,
                error_code: None,
                error: None,
            },
        };
        let run_succeeded = matches!(
            &outcome,
            RunOutcome::Reply {
                succeeded: true,
                ..
            }
        );
        let spawn_compaction = run_succeeded.then_some(|events: &[Event]| {
            maybe_spawn_background_compaction(
                &deps,
                state,
                &pending,
                &offered,
                &recorder,
                protocol,
                events,
                background_session_time_zone.clone(),
            );
        });
        match Box::pin(finish_completion_with_post_hook(
            store,
            state,
            &pending,
            outcome,
            runs,
            recorder.log.host(),
            Some(recorder.tainted),
            Some(recorder.external_taint),
            spawn_compaction,
        ))
        .await?
        {
            Finished::SteersPending => {
                // The reply is a completed step now; rebuild the next request
                // from the record, which replays the answer and leaves the
                // steer for this step's boundary. The Run keeps the Bot's
                // execution place while this continuation works, so a second
                // Message sent during it steers the same Run.
                let Some(next) = steered_continuation(
                    store,
                    state,
                    blobs,
                    computer,
                    &pending,
                    &recorder.mcp,
                    recorder.log.parts.capabilities.memory_cutoff_seq,
                    yielded_run,
                )
                .await?
                else {
                    return Ok(Finished::Cancelled);
                };
                recorder.pending_control_request = None;
                recorder.recorded_control_request_wait = false;
                history = next.history;
                recorder.log.history_cursors = next.history_cursors;
                attach_turn_pictures(store, state, &mut history, &pending, blobs).await;
                continuation = None;
                resume = next.resume;
                start_step = Some(next.start_step);
                base_usage = next.base_usage;
            }
            Finished::Completed(events) => {
                return Ok(Finished::Completed(events));
            }
            finished => return Ok(finished),
        }
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use serde_json::json;

    use super::PendingRun;
    use super::settle_completion;
    use neha_record::state::{RunView, SharedState, State};

    fn shared_state(state: State) -> SharedState {
        SharedState::new(
            state,
            std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
        )
    }

    #[test]
    fn a_plain_vision_turn_skips_the_history_snapshot_query() {
        let plain = vec![neha_loop::model::Message::user("hello")];
        assert!(!super::current_turn_needs_snapshot(&plain, None));

        let attached = vec![neha_loop::model::Message::user(
            "[File id=00000000-0000-0000-0000-000000000001 name=\"a.png\"]",
        )];
        assert!(super::current_turn_needs_snapshot(&attached, None));
        assert!(
            !super::current_turn_needs_snapshot(&attached, Some(Id::new())),
            "a Subagent never loads this User-attachment snapshot"
        );
    }

    /// A Bot boundary with no live channel, for environment and offer rules
    /// that never reach a Computer.
    struct NoLinks {
        local_control: bool,
        apps: bool,
        hosted_workers: bool,
        worker_space_url: Option<String>,
    }

    impl crate::ports::BotLinksPort for NoLinks {
        fn online(&self, _computer: Id) -> bool {
            false
        }

        fn path_style(&self, _computer: Id) -> neha::folder::PathStyle {
            neha::folder::PathStyle::Posix
        }

        fn hosted_workers(&self) -> bool {
            self.hosted_workers
        }

        fn channel_version(&self, _computer: Id) -> Option<u32> {
            None
        }

        fn access_capabilities(&self, _computer: Id) -> crate::ports::BotComputerAccess {
            Default::default()
        }

        fn read_isolation(&self, _computer: Id) -> Option<neha::computer::ReadIsolationReport> {
            None
        }

        fn lock_revocations(
            &self,
        ) -> futures_util::future::BoxFuture<'_, neha_record::locks::LockGuard<'_>> {
            Box::pin(async { std::future::pending().await })
        }

        fn notify_background_changed(&self, _computer: Id, _acting: Option<Id>) {}

        fn stop_background_scope(
            &self,
            _computer: Id,
            _bot: &str,
            _owner_key: Option<&str>,
            _session: Option<&str>,
        ) {
        }

        fn origin(&self, _computer: Id) -> Option<String> {
            None
        }

        fn public_host(&self) -> Option<String> {
            None
        }

        fn worker_space_url(&self) -> Option<String> {
            self.worker_space_url.clone()
        }

        fn offers_screen(&self, _computer: Id, _kind: &str) -> bool {
            false
        }

        fn offers_apps(
            &self,
            _state: &neha_record::state::State,
            _computer: &neha_record::state::ComputerView,
            _acting: Id,
        ) -> bool {
            self.apps
        }

        fn supports_local_control(&self, _computer: Id) -> bool {
            self.local_control
        }

        fn computer_resetting(&self, _computer: Id) -> bool {
            false
        }
    }

    fn run_view(run: Id) -> RunView {
        let mut view: RunView = serde_json::from_value(json!({
            "id": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": neha_record::state::RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.allow_silent = true;
        view
    }

    #[test]
    fn a_cache_key_is_stable_per_conversation_and_isolated_by_bot_thread_and_subagent() {
        let bot = Id::new();
        let other_bot = Id::new();
        let chat = Id::new();
        let thread = Id::new();
        let other_thread = Id::new();
        let first = Id::new();
        let second = Id::new();
        let elsewhere = Id::new();
        let other_bot_run = Id::new();
        let subagent = Id::new();
        let sibling = Id::new();
        let subagent_run = Id::new();
        let sibling_run = Id::new();
        let later_subagent_run = Id::new();
        let mut state = State::default();
        for (run, run_bot, run_thread) in [
            (first, bot, thread),
            (second, bot, thread),
            (elsewhere, bot, other_thread),
            (other_bot_run, other_bot, thread),
        ] {
            let mut view = run_view(run);
            view.bot = run_bot;
            view.chat = chat;
            view.thread_id = Some(run_thread);
            state.runs.insert(run, view);
        }
        for (run, child) in [
            (subagent_run, subagent),
            (sibling_run, sibling),
            (later_subagent_run, subagent),
        ] {
            let mut view = run_view(run);
            view.bot = bot;
            view.chat = chat;
            view.thread_id = Some(thread);
            view.subagent = Some(child);
            state.runs.insert(run, view);
        }
        let shared = shared_state(state);
        let key = super::cache_key_for_run(&shared, first).expect("the Run holds a key");

        assert!(key.starts_with("neha:"), "{key}");
        assert_eq!(key.len(), "neha:".len() + 32, "the digest is truncated");
        assert!(
            key["neha:".len()..]
                .chars()
                .all(|character| character.is_ascii_hexdigit()),
            "the key names no Conversation text: {key}"
        );
        assert_eq!(
            key,
            super::cache_key_for_run(&shared, second).expect("the other Run holds a key"),
            "a later Run in the same Bot and Thread keeps the same key"
        );
        assert_ne!(
            key,
            super::cache_key_for_run(&shared, elsewhere).expect("the other Thread holds a key"),
            "another Thread keeps its own cache route"
        );
        assert_ne!(
            key,
            super::cache_key_for_run(&shared, other_bot_run).expect("the other Bot holds a key"),
            "another Bot keeps its own cache route"
        );
        let subagent_key =
            super::cache_key_for_run(&shared, subagent_run).expect("the Subagent Run holds a key");
        assert_ne!(
            key, subagent_key,
            "a Subagent Run keeps its own cache route"
        );
        assert_eq!(
            subagent_key,
            super::cache_key_for_run(&shared, later_subagent_run)
                .expect("the later Subagent Run holds a key"),
            "a later Run of the same Subagent keeps the same key"
        );
        assert_ne!(
            subagent_key,
            super::cache_key_for_run(&shared, sibling_run).expect("the sibling Run holds a key"),
            "sibling Subagents keep their own cache routes"
        );
    }

    #[test]
    fn an_empty_reply_after_a_visible_action_is_not_silent() {
        let run = Id::new();
        let mut state = State::default();
        let mut view = run_view(run);
        view.actions.push(
            serde_json::from_value(json!({
                "id": Id::new(),
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "true"},
                "status": "succeeded",
                "output": "ok",
                "truncated": false,
                "omitted_bytes": 0,
            }))
            .unwrap(),
        );
        state.runs.insert(run, view);
        let shared = shared_state(state);
        let error = settle_completion(&shared, run, true, String::new(), true, None)
            .expect_err("a run that acted cannot end silently on nothing");
        assert!(
            error.to_string().contains("empty reply"),
            "the refusal names the empty answer: {error}"
        );
    }

    #[test]
    fn a_recorded_ping_user_uses_its_scrubbed_reason_and_a_withheld_reason_never_summons() {
        use neha::record::{RecordedCall, RunReply};

        let acting = Id::new();
        let run = Id::new();
        let recorded_call = |arguments: serde_json::Value| RecordedCall {
            call: "call-1".to_owned(),
            tool: neha_loop::tools::PING_USER.to_owned(),
            server: None,
            model_name: None,
            arguments,
            refused: None,
        };
        let reply = |call: RecordedCall| RunReply {
            run,
            step: 1,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![call],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),
            web_activities: Vec::new(),
        };

        let mut state = State::default();
        let mut view = run_view(run);
        view.acting = acting;
        state.runs.insert(run, view);
        state.replies.insert(
            run,
            vec![reply(recorded_call(json!({
                "kind": "decision",
                "reason": "Use the deploy plan",
                "users": [],
            })))],
        );
        state.memory_answers.insert(
            (run, 1, "call-1".to_owned()),
            "Recorded. The User will see this request when you finish.".to_owned(),
        );
        let shared = shared_state(state);
        let summon = super::pending_summon_from_state(&shared, run, acting)
            .unwrap()
            .expect("the recorded ping_user builds a summon");
        assert_eq!(summon.kind, Some(neha::record::SummonKind::Decision));
        assert_eq!(summon.reason, "Use the deploy plan");
        assert_eq!(summon.users, vec![acting]);
        assert_eq!(
            settle_completion(
                &shared,
                run,
                true,
                "NO_REPLY".to_owned(),
                true,
                Some(summon.reason.as_str()),
            )
            .unwrap(),
            ("Use the deploy plan".to_owned(), false),
            "the fallback MessageAdded carries only the recorded scrubbed reason"
        );

        // record_arguments removes a reason that matched a Vault secret, so
        // the recorded call no longer parses and no summon or fallback text
        // can carry the original secret.
        let mut withheld = State::default();
        let mut view = run_view(run);
        view.acting = acting;
        withheld.runs.insert(run, view);
        withheld.replies.insert(
            run,
            vec![reply(recorded_call(
                json!({"kind": "decision", "users": []}),
            ))],
        );
        withheld.memory_answers.insert(
            (run, 1, "call-1".to_owned()),
            "Recorded. The User will see this request when you finish.".to_owned(),
        );
        let shared = shared_state(withheld);
        assert!(
            super::pending_summon_from_state(&shared, run, acting)
                .unwrap()
                .is_none(),
            "a withheld reason cannot reconstruct a summon"
        );
    }

    #[test]
    fn pending_summon_blocked_targets_default_to_task_owners_and_acting_and_are_bounded() {
        use neha::record::{RecordedCall, RunReply};

        let acting = Id::new();
        let run = Id::new();
        let mut state = State::default();
        let mut view = run_view(run);
        view.acting = acting;
        let tasks: Vec<Id> = (0..=neha::record::MAX_SUMMON_TARGETS)
            .map(|_| Id::new())
            .collect();
        for (index, task) in tasks.iter().enumerate() {
            let reason = if index == 0 {
                "bad\u{0007}reason".to_owned()
            } else {
                format!("blocked {index}")
            };
            view.actions.push(
                serde_json::from_value(json!({
                    "id": Id::new(),
                    "step": 1,
                    "tool": neha_loop::tools::TASK_SET_STATE,
                    "arguments": {
                        "task": task,
                        "state": "blocked",
                        "reason": reason,
                    },
                    "status": "succeeded",
                    "output": json!({"task": task, "state": "blocked"}).to_string(),
                    "truncated": false,
                    "omitted_bytes": 0,
                }))
                .unwrap(),
            );
        }
        state.runs.insert(run, view);
        state.replies.insert(
            run,
            vec![RunReply {
                run,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: vec![RecordedCall {
                    call: "call-ping".to_owned(),
                    tool: neha_loop::tools::PING_USER.to_owned(),
                    server: None,
                    model_name: None,
                    arguments: json!({"kind": "decision", "reason": "Pick one", "users": []}),
                    refused: None,
                }],
                usage: None,
                decision: None,
                consumed_deliveries: Vec::new(),
                web_activities: Vec::new(),
            }],
        );
        state
            .memory_answers
            .insert((run, 1, "call-ping".to_owned()), "Recorded.".to_owned());
        let shared = shared_state(state);
        let summon = super::pending_summon_from_state(&shared, run, acting)
            .unwrap()
            .expect("the summon exists");
        assert!(
            summon.users.is_empty(),
            "implicit ping_user targets stay empty so Task owners plus acting are included"
        );
        assert_eq!(summon.tasks.len(), neha::record::MAX_SUMMON_TARGETS);
        assert_eq!(summon.reason, "Pick one");

        // A blocked-only turn with no ping_user uses the first blocked
        // reason, scrubbed of control characters.
        let mut blocked = State::default();
        let mut view = run_view(run);
        view.acting = acting;
        view.actions.push(
            serde_json::from_value(json!({
                "id": Id::new(),
                "step": 1,
                "tool": neha_loop::tools::TASK_SET_STATE,
                "arguments": {
                    "task": tasks[0],
                    "state": "blocked",
                    "reason": "bad\u{0007}reason",
                },
                "status": "succeeded",
                "output": json!({"task": tasks[0], "state": "blocked"}).to_string(),
                "truncated": false,
                "omitted_bytes": 0,
            }))
            .unwrap(),
        );
        blocked.runs.insert(run, view);
        let shared = shared_state(blocked);
        let summon = super::pending_summon_from_state(&shared, run, acting)
            .unwrap()
            .expect("the blocked Task builds a summon");
        assert_eq!(summon.kind, None);
        assert_eq!(summon.reason, "badreason");
        assert_eq!(summon.tasks, vec![tasks[0]]);
        assert!(summon.users.is_empty());
    }

    #[test]
    fn an_empty_reply_on_a_silent_run_with_nothing_visible_stays_silent() {
        let run = Id::new();
        let mut state = State::default();
        state.runs.insert(run, run_view(run));
        let shared = shared_state(state);
        assert_eq!(
            settle_completion(&shared, run, true, String::new(), true, None).unwrap(),
            (String::new(), true)
        );
    }

    #[test]
    fn an_automation_reply_after_a_visible_action_may_still_end_silently() {
        let run = Id::new();
        let mut state = State::default();
        let mut view = run_view(run);
        view.origin = neha::record::RunOrigin::Automation;
        view.actions.push(
            serde_json::from_value(json!({
                "id": Id::new(),
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "true"},
                "status": "succeeded",
                "output": "ok",
                "truncated": false,
                "omitted_bytes": 0,
            }))
            .unwrap(),
        );
        state.runs.insert(run, view);
        let shared = shared_state(state);

        // Automation checks with shell or browser tools; `NO_REPLY` ends the
        // Run quietly instead of posting the sentinel into the Chat.
        assert_eq!(
            settle_completion(&shared, run, true, "NO_REPLY".to_owned(), true, None).unwrap(),
            (String::new(), true)
        );
        // An addressed Run must answer; literal `NO_REPLY` is rejected rather
        // than posted into the Chat.
        shared.write().unwrap().addressed_by_steer_runs.insert(run);
        assert!(
            settle_completion(&shared, run, true, "NO_REPLY".to_owned(), true, None).is_err(),
            "literal NO_REPLY must never be settled as a User-visible message"
        );
    }

    #[test]
    fn a_process_event_or_delivery_reply_after_a_visible_action_may_still_end_silently() {
        for origin in [
            neha::record::RunOrigin::ProcessEvent,
            neha::record::RunOrigin::SubagentDelivery,
        ] {
            let run = Id::new();
            let mut state = State::default();
            let mut view = run_view(run);
            view.origin = origin;
            view.actions.push(
                serde_json::from_value(json!({
                    "id": Id::new(),
                    "step": 1,
                    "tool": "shell",
                    "arguments": {"command": "git status"},
                    "status": "succeeded",
                    "output": "ok",
                    "truncated": false,
                    "omitted_bytes": 0,
                }))
                .unwrap(),
            );
            state.runs.insert(run, view);
            let shared = shared_state(state);

            assert_eq!(
                settle_completion(&shared, run, true, "NO_REPLY".to_owned(), true, None).unwrap(),
                (String::new(), true)
            );
            shared.write().unwrap().addressed_by_steer_runs.insert(run);
            assert!(
                settle_completion(&shared, run, true, "NO_REPLY".to_owned(), true, None).is_err(),
                "addressed {origin:?} must not publish literal NO_REPLY"
            );
        }
    }

    #[test]
    fn a_non_quiet_reply_after_a_visible_action_never_leaks_the_sentinel() {
        let run = Id::new();
        let mut state = State::default();
        let mut view = run_view(run);
        view.actions.push(
            serde_json::from_value(json!({
                "id": Id::new(),
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "true"},
                "status": "succeeded",
                "output": "ok",
                "truncated": false,
                "omitted_bytes": 0,
            }))
            .unwrap(),
        );
        state.runs.insert(run, view);
        let shared = shared_state(state);
        assert!(
            settle_completion(&shared, run, true, "NO_REPLY".to_owned(), true, None).is_err(),
            "literal NO_REPLY must be rejected instead of posted"
        );
    }

    #[test]
    fn restored_loaded_tools_read_only_the_runs_own_load_answers() {
        use neha::record::{RecordedCall, RunReply};

        use crate::run::journal::{ExposedMcpTool, McpCatalog};

        let parent = Id::new();
        let child = Id::new();
        let server = Id::new();
        let mut state = State::default();
        let reply = |run: Id, step: u32, call: &str, tool: &str| RunReply {
            run,
            step,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![RecordedCall {
                call: call.to_owned(),
                tool: tool.to_owned(),
                server: None,
                model_name: None,
                arguments: json!({"tools": ["docs/search"]}),
                refused: None,
            }],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),

            web_activities: Vec::new(),
        };
        state.replies.insert(
            parent,
            vec![reply(
                parent,
                1,
                "load-parent",
                neha_loop::tools::LOAD_TOOLS,
            )],
        );
        state.replies.insert(
            child,
            vec![
                reply(child, 1, "load-child", neha_loop::tools::LOAD_TOOLS),
                // A Memory call answers with text of its own, not a load.
                reply(child, 2, "remember-child", neha_loop::tools::REMEMBER),
            ],
        );
        let loaded = |names: &[&str]| json!({"loaded": names}).to_string();
        state.memory_answers.insert(
            (parent, 1, "load-parent".to_owned()),
            loaded(&["docs/parent", neha_loop::tools::SPACE_INFO, "docs/stale"]),
        );
        state
            .memory_answers
            .insert((child, 1, "load-child".to_owned()), loaded(&["docs/child"]));
        state.memory_answers.insert(
            (child, 2, "remember-child".to_owned()),
            loaded(&["docs/remembered"]),
        );
        let catalog = McpCatalog::build(
            ["parent", "child", "remembered"]
                .into_iter()
                .map(|name| ExposedMcpTool {
                    model_name: String::new(),
                    server,
                    server_name: "docs".to_owned(),
                    tool: name.to_owned(),
                    description: format!("The {name} tool."),
                    input_schema: json!({"type": "object"}),
                    ui_resource: None,
                    read_only_hint: Some(true),
                    destructive_hint: false,
                    computer: None,
                })
                .collect(),
        )
        .with_neha_group();
        let shared = shared_state(state);

        let mut parent_tools = Vec::new();
        super::restore_loaded_tools(&shared, parent, &catalog, &mut parent_tools);
        assert_eq!(
            parent_tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["mcp__docs__parent", neha_loop::tools::SPACE_INFO],
            "a parent Run rebuilds only its own loaded schemas, built-ins included, and skips a stale name"
        );

        let mut child_tools = Vec::new();
        super::restore_loaded_tools(&shared, child, &catalog, &mut child_tools);
        assert_eq!(
            child_tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["mcp__docs__child"],
            "a load_tools answer rebuilds its child schemas and not a Memory answer"
        );
    }

    /// The one Run request an environment test reads.
    fn pending_run(bot: &neha_record::state::BotView, run: &RunView, computer: Id) -> PendingRun {
        use neha_record::state::{ChatStatus, ChatView, ConversationView};

        let chat = ChatView {
            id: bot.chat,
            owner: bot.owner,
            bot: bot.id,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
            work_plan: None,
            work_plan_summary: None,
        };
        let model = serde_json::from_value(json!({
            "id": Id::new(),
            "provider": Id::new(),
            "name": "model",
            "context_limit": 1000,
            "max_output": 100,
            "reads_images": false,
            "thinks": false,
            "is_default": false,
        }))
        .unwrap();
        let provider = serde_json::from_value(json!({
            "id": Id::new(),
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
        }))
        .unwrap();
        PendingRun {
            subagent: None,
            input: None,
            locale: None,
            run: run.id,
            chat: ConversationView::Chat(chat),
            thread_id: run.thread_id,
            bot: bot.clone(),
            computer,
            acting: bot.owner,
            message: run.message,
            command: run.command,
            allow_silent: false,
            origin: neha::record::RunOrigin::User,
            origin_attended: run.origin_attended,
            quiet: false,
            automation_command: None,
            cwd: None,
            cwd_configured: false,
            access: Default::default(),
            once_grant: None,
            once_read_grant: None,
            model,
            provider,
            api_key: String::new(),
            thinking: None,
            web_search: Default::default(),
            allowed_origins: Vec::new(),
        }
    }

    #[tokio::test]
    async fn an_ssh_home_run_receives_no_environment() {
        let owner = Id::new();
        let computer = Id::new();
        let bot: neha_record::state::BotView = serde_json::from_value(json!({
            "id": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": Id::new(),
        }))
        .unwrap();
        let mut run = run_view(Id::new());
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(computer);
        let mut state = State::default();
        state.bots.insert(bot.id, bot.clone());
        state.runs.insert(run.id, run.clone());
        state.computers.insert(
            computer,
            neha_record::entities::recorded_computer(
                computer,
                owner,
                "ssh".to_owned(),
                "/srv".to_owned(),
                "Build Box".to_owned(),
                neha::record::ComputerSharing::Shared,
                false,
                Some(neha::record::SshComputerConfig {
                    host: "build.example.com".to_owned(),
                    port: 22,
                    username: "ada".to_owned(),
                    host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                        .to_owned(),
                    auth_kind: neha::record::SshAuthKind::PrivateKey,
                    read_only: false,
                }),
                None,
                None,
            )
            .unwrap(),
        );
        let shared = shared_state(state);
        let runtime = crate::runtime::SharedRuntime::default();
        let pending = pending_run(&bot, &run, computer);
        let links = NoLinks {
            local_control: false,
            apps: false,
            hosted_workers: false,
            worker_space_url: None,
        };

        let environment = super::bot_environment(
            &shared,
            &runtime,
            Some("http://127.0.0.1:1"),
            &pending,
            false,
            &links,
        )
        .expect("the environment resolves");

        assert!(
            environment.is_empty(),
            "an SSH host receives no environment: {environment:?}"
        );
        assert!(
            runtime
                .lock()
                .expect("the runtime state")
                .bot_tokens
                .is_empty(),
            "no run token is minted for a host that cannot carry one"
        );
    }

    #[test]
    fn a_worker_hosted_run_uses_the_worker_space_origin_from_its_links() {
        use neha_record::state::{BotView, State};

        let owner = Id::new();
        let computer = Id::new();
        let bot: BotView = serde_json::from_value(json!({
            "id": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": Id::new(),
        }))
        .unwrap();
        let mut run = run_view(Id::new());
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(computer);
        let mut state = State::default();
        state.bots.insert(bot.id, bot.clone());
        state.runs.insert(run.id, run.clone());
        state.computers.insert(
            computer,
            neha_record::entities::recorded_computer(
                computer,
                owner,
                "hosted".to_owned(),
                "/srv".to_owned(),
                "Worker".to_owned(),
                neha::record::ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .unwrap(),
        );
        let shared = shared_state(state);
        let runtime = crate::runtime::SharedRuntime::default();
        let pending = pending_run(&bot, &run, computer);
        let space_url = |environment: &[(String, String)]| {
            environment
                .iter()
                .find(|(key, _)| key == "NEHA_SPACE_URL")
                .map(|(_, value)| value.clone())
        };

        let links = NoLinks {
            local_control: false,
            apps: false,
            hosted_workers: true,
            worker_space_url: Some("http://host.docker.internal:8790".to_owned()),
        };
        let environment = super::bot_environment(
            &shared,
            &runtime,
            Some("https://public.example"),
            &pending,
            true,
            &links,
        )
        .expect("the environment resolves");
        assert_eq!(
            space_url(&environment).as_deref(),
            Some("http://host.docker.internal:8790"),
            "a worker-backed Computer reaches the Space at its internal origin"
        );

        let fallback = NoLinks {
            local_control: false,
            apps: false,
            hosted_workers: true,
            worker_space_url: None,
        };
        let environment = super::bot_environment(
            &shared,
            &runtime,
            Some("https://public.example"),
            &pending,
            true,
            &fallback,
        )
        .expect("the environment resolves");
        assert_eq!(
            space_url(&environment).as_deref(),
            Some("https://public.example"),
            "without a worker origin the public origin stays in use"
        );
    }

    #[test]
    fn a_solo_board_offers_local_screen_takeover_until_shared() {
        use neha_record::state::{
            BoardView, BotView, ChatStatus, ChatView, ConversationView, State,
        };

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let board = Id::new();
        let bot_view: BotView = serde_json::from_value(json!({
            "id": bot,
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": chat,
        }))
        .unwrap();
        let mut run = run_view(Id::new());
        run.bot = bot;
        run.chat = chat;
        run.acting = owner;
        let chat_request = pending_run(&bot_view, &run, computer);
        let mut state = State::default();
        state.chats.insert(
            chat,
            ChatView {
                id: chat,
                owner,
                bot,
                status: ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        state.computers.insert(
            computer,
            neha_record::entities::recorded_computer(
                computer,
                owner,
                "local".to_owned(),
                "/tmp/workspace".to_owned(),
                "Home".to_owned(),
                neha::record::ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .unwrap(),
        );
        let board_view: BoardView = serde_json::from_value(json!({
            "board": board,
            "owner": owner,
            "name": "Ops",
            "standalone": true,
            "claimants": [],
            "tags": [],
            "created": neha::time::Timestamp::UNIX_EPOCH,
            "members": [{"member": {"kind": "bot", "id": bot}, "role": "post"}],
        }))
        .unwrap();
        state.boards.insert(board, board_view.clone());
        let shared = shared_state(state);
        let links = NoLinks {
            local_control: true,
            apps: false,
            hosted_workers: false,
            worker_space_url: None,
        };
        assert!(super::screens_offered(&shared, &chat_request, &links).takeover);
        let mut board_request = pending_run(&bot_view, &run, computer);
        board_request.chat = ConversationView::Board(board_view);
        assert!(
            super::screens_offered(&shared, &board_request, &links).takeover,
            "a solo Board offers Local takeover"
        );
        shared
            .write()
            .unwrap()
            .boards
            .get_mut(&board)
            .unwrap()
            .members
            .push(
                serde_json::from_value(json!({
                    "member": {"kind": "user", "id": Id::new()},
                    "role": "post",
                }))
                .unwrap(),
            );
        assert!(
            !super::screens_offered(&shared, &board_request, &links).takeover,
            "a shared Board keeps Local takeover read-only"
        );

        // A Local Home with app tools but no screen-control channel still
        // offers request_control: the User handles the task directly and the
        // Space resumes the Run without waiting for a Screen claim.
        let app_links = NoLinks {
            local_control: false,
            apps: true,
            hosted_workers: false,
            worker_space_url: None,
        };
        let local_offer = super::screens_offered(&shared, &chat_request, &app_links);
        assert!(local_offer.app_tools);
        assert!(
            local_offer.takeover,
            "a solo Local Home with app tools offers human assistance"
        );
        assert!(
            !super::screens_offered(&shared, &board_request, &app_links).takeover,
            "a shared Board keeps app-only Local assistance read-only"
        );

        // A headless Hosted Home Computer with an eligible granted Local
        // Computer offering apps receives `app_tools` without leaking
        // `request_control` (`takeover` stays false).
        let hosted = Id::new();
        let granted_local = Id::new();
        let hosted_bot = Id::new();
        let hosted_chat = Id::new();
        let hosted_bot_view: BotView = serde_json::from_value(json!({
            "id": hosted_bot,
            "owner": owner,
            "name": "Neha",
            "computer": hosted,
            "chat": hosted_chat,
        }))
        .unwrap();
        let mut hosted_run = run_view(Id::new());
        hosted_run.bot = hosted_bot;
        hosted_run.chat = hosted_chat;
        hosted_run.acting = owner;
        hosted_run.computer = Some(hosted);
        let hosted_request = pending_run(&hosted_bot_view, &hosted_run, hosted);
        {
            let mut guard = shared.write().unwrap();
            guard.computers.insert(
                hosted,
                neha_record::entities::recorded_computer(
                    hosted,
                    owner,
                    "hosted".to_owned(),
                    "/workspace".to_owned(),
                    "Space Computer".to_owned(),
                    neha::record::ComputerSharing::Shared,
                    false,
                    None,
                    None,
                    None,
                )
                .unwrap(),
            );
            guard.computers.insert(
                granted_local,
                neha_record::entities::recorded_computer(
                    granted_local,
                    owner,
                    "local".to_owned(),
                    "C:\\work".to_owned(),
                    "szf-work".to_owned(),
                    neha::record::ComputerSharing::Shared,
                    false,
                    None,
                    None,
                    None,
                )
                .unwrap(),
            );
            guard.bots.insert(hosted_bot, hosted_bot_view.clone());
            guard.chats.insert(
                hosted_chat,
                ChatView {
                    id: hosted_chat,
                    owner,
                    bot: hosted_bot,
                    status: ChatStatus::Idle,
                    active_run: None,
                    plan: None,
                    waiting: None,
                    background: None,
                    last_message_preview: None,
                    work_plan: None,
                    work_plan_summary: None,
                },
            );
            let hosted_run_id = hosted_run.id;
            guard.runs.insert(hosted_run_id, hosted_run);
            guard.attended_runs.insert(hosted_run_id);
            guard.computer_order.push(hosted);
            guard.computer_order.push(granted_local);
            guard.computer_grants.insert((granted_local, hosted_bot));
        }
        struct GrantedAppLinks;
        impl crate::ports::BotLinksPort for GrantedAppLinks {
            fn online(&self, _computer: Id) -> bool {
                true
            }
            fn hosted_workers(&self) -> bool {
                false
            }
            fn path_style(&self, _computer: Id) -> neha::folder::PathStyle {
                neha::folder::PathStyle::Posix
            }
            fn declared_path_style(&self, _computer: Id) -> Option<neha::folder::PathStyle> {
                None
            }
            fn reported_workspace(&self, _computer: Id) -> Option<String> {
                None
            }
            fn run_workspace(&self, _run: Id, _computer: Id) -> Option<String> {
                None
            }
            fn channel_version(&self, _computer: Id) -> Option<u32> {
                None
            }
            fn computer_update_status(
                &self,
                _computer: Id,
            ) -> Option<neha::computer::ComputerUpdateStatus> {
                None
            }
            fn access_capabilities(&self, _computer: Id) -> crate::ports::BotComputerAccess {
                crate::ports::BotComputerAccess::default()
            }
            fn read_isolation(&self, _computer: Id) -> Option<neha::computer::ReadIsolationReport> {
                None
            }
            fn lock_revocations(
                &self,
            ) -> futures_util::future::BoxFuture<'_, neha_record::locks::LockGuard<'_>>
            {
                unreachable!("not used")
            }
            fn notify_background_changed(&self, _computer: Id, _acting: Option<Id>) {}
            fn stop_background_scope(
                &self,
                _computer: Id,
                _bot: &str,
                _owner_key: Option<&str>,
                _session: Option<&str>,
            ) {
            }
            fn origin(&self, _computer: Id) -> Option<String> {
                None
            }
            fn public_host(&self) -> Option<String> {
                None
            }
            fn offers_screen(&self, _computer: Id, _kind: &str) -> bool {
                false
            }
            fn offers_apps(
                &self,
                _state: &State,
                computer: &neha_record::state::ComputerView,
                _acting: Id,
            ) -> bool {
                computer.kind == "local"
            }
            fn supports_local_control(&self, _computer: Id) -> bool {
                true
            }
            fn computer_resetting(&self, _computer: Id) -> bool {
                false
            }
        }
        let offer = super::screens_offered(&shared, &hosted_request, &GrantedAppLinks);
        assert_eq!(
            offer,
            super::ScreenOffer {
                hosted_images: false,
                hosted_browser: false,
                app_tools: true,
                takeover: false,
            },
            "headless Hosted Home with granted Local app control gets app_tools without takeover"
        );
    }

    #[tokio::test]
    async fn a_background_step_ends_when_the_space_drains_or_stops() {
        let runs = std::sync::Arc::new(crate::run::RunQueue::new());
        // A step parked on a pending future is cancelled by the drain signal.
        let (never_tx, never_rx) = tokio::sync::oneshot::channel::<()>();
        let draining = {
            let runs = std::sync::Arc::clone(&runs);
            tokio::spawn(async move {
                super::background_step(&runs, async {
                    let _ = never_rx.await;
                    7u8
                })
                .await
            })
        };
        tokio::task::yield_now().await;
        runs.begin_drain();
        assert_eq!(
            draining.await.unwrap(),
            None,
            "a drain stops the background step"
        );
        drop(never_tx);

        // A stop that already landed is observed before any step work starts.
        let stopped = std::sync::Arc::new(crate::run::RunQueue::new());
        stopped.stop();
        assert_eq!(
            super::background_step(&stopped, std::future::pending::<()>()).await,
            None,
            "a stopped Space runs no background step"
        );
    }

    #[test]
    fn a_failed_recovered_completion_closes_unfinished_actions() {
        use neha::model::RunFailureCode;
        use neha::record::{Author, EventKind};
        use neha_record::state::BotView;

        let owner = Id::new();
        let computer = Id::new();
        let run = Id::new();
        let bot: BotView = serde_json::from_value(json!({
            "id": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": Id::new(),
        }))
        .unwrap();
        let mut view = run_view(run);
        view.bot = bot.id;
        view.chat = bot.chat;
        view.acting = owner;
        view.computer = Some(computer);
        let action = Id::new();
        view.actions.push(
            serde_json::from_value(json!({
                "id": action,
                "step": 1,
                "tool": "write_file",
                "arguments": {"path": "note.txt", "content": "asked"},
                "status": "unknown",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
            }))
            .unwrap(),
        );
        let mut state = State::default();
        state.bots.insert(bot.id, bot.clone());
        state.runs.insert(run, view.clone());
        let shared = shared_state(state);
        let pending = pending_run(&bot, &view, computer);

        let drafts = super::completion_drafts(
            &shared,
            &pending,
            "I could not continue after the interruption".to_owned(),
            neha::usage::Usage::default(),
            false,
            true,
            None,
            None,
            false,
            Some(RunFailureCode::Interrupted),
            Some("the recovered action could not be verified".to_owned()),
            None,
        )
        .expect("the failed completion drafts");

        let action_pos = drafts
            .iter()
            .position(|draft| {
                draft.kind == EventKind::ActionFinished && draft.data["action"] == json!(action)
            })
            .expect("the unfinished Action gets an ActionFinished");
        assert_eq!(drafts[action_pos].data["status"], json!("unknown"));
        assert_eq!(drafts[action_pos].author, Author::Bot(bot.id));
        let run_pos = drafts
            .iter()
            .position(|draft| draft.kind == EventKind::RunFinished)
            .expect("the failed completion writes RunFinished");
        assert!(
            action_pos < run_pos,
            "the unfinished Action closes before the Run ends"
        );
    }
}
