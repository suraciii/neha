//! Model execution for new and resumed Runs.
//!
//! This module owns the request loop, completion writes, and the recovery
//! actions around an execution. Prompt and history projection live in
//! [`super::prompt`]. The command surface supplies its MCP launch capabilities,
//! recovery planner, and Computer runtime through narrow traits so this module
//! never depends on command handlers.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{
    ActionStatus as RecordedActionStatus, Author, Event, EventDraft, EventKind, McpTransport,
};
use neha::surface::ProviderProtocol;
use neha_computer::{Action, ActionResult, ByteError, ComputerRuntime, LocalRuntime, Picture};
use neha_loop::model::Message as LoopMessage;
use neha_loop::{Continuation, LoopError, Resume, RunOutcome, RunRequest, Yield};
use serde_json::{Value, json};

use crate::blobs::Blobs;
use crate::bot::error::BotError;
use crate::computer_link::ComputerLinks;
use crate::conversation::drafts::MessageDraft;
use crate::conversation::route::resolve_message_mentions;
use crate::local::LocalPluginRoot;
use crate::model::{ModelClient, SpaceModel};
use crate::remote::RemoteRuntime;
use crate::secrets::Secrets;
use crate::server::FanoutRouter;
use crate::ssh::{SshPool, SshRuntime, SshTarget};
use crate::state::{
    ActionView, ComputerView, ModelView, ProviderView, RunStatus, RunView, SharedRuntime,
};
use crate::store::{AppendRequest, ProjectedStore};
use neha::diagnostics::scrub_error;

use super::RunQueue;
use super::journal::{
    CallIndex, Compactor, ExposedMcpTool, InstructionState, McpCatalog, ReasoningRedactor, RunLog,
    RunRecorder, ToolCatalog, TrustedMcp,
};
use super::lifecycle::{ContinuePlan, PendingRun, RecoveryPlan, known_usage, run_is_active};
use super::prompt::{
    compaction_span_from_snapshot, history_messages_from_snapshot, load_history_snapshot,
    prompt_for_with_previews, run_tools_and_skills,
};

/// The object-safe asynchronous MCP credential read used by a Run.
pub(crate) type McpCredentialFuture<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<crate::mcp::ResolvedMcpCredential, crate::mcp::McpCredentialError>,
            > + Send
            + 'a,
    >,
>;

/// The object-safe asynchronous stdio specification used by a Run.
pub(crate) type StdioSpecFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<crate::stdio::StdioSpec, String>> + Send + 'a>,
>;

/// The command-side MCP capabilities a run's tool offer needs.
pub(crate) trait RunMcpCapabilities: Send + Sync {
    /// Returns the deployment's sign-in and egress policy.
    fn security(&self) -> crate::config::SecurityPolicy;

    /// Returns the OAuth client that refreshes and finishes sign-ins.
    fn oauth(&self) -> &crate::oauth::OAuthClient;

    /// Returns the Deployment Operator's preconfigured OAuth clients.
    fn deployment_oauth_clients(&self) -> &[crate::config::OAuthClientConfig];

    /// Returns the credential a call by the acting User would find.
    fn selected_mcp_credential<'a>(
        &'a self,
        secrets: &'a Secrets,
        server: Id,
        acting: Id,
    ) -> McpCredentialFuture<'a>;

    /// Resolves one stdio server's launch specification.
    fn stdio_spec<'a>(
        &'a self,
        state: crate::state::StateRef<'a>,
        local_plugins: Option<&'a LocalPluginRoot>,
        secrets: &'a Secrets,
        bot: Id,
        acting: Id,
        server: &'a crate::state::McpServerView,
    ) -> StdioSpecFuture<'a>;
}

/// The recovery replanning a run needs after verifying an unknown action.
pub(crate) trait RunRecoveryPlanner: Send + Sync {
    /// Rebuilds the recovery plan from the record and the run's tool catalog.
    fn prepare_recovery<'a>(
        &'a self,
        store: &'a ProjectedStore,
        state: crate::state::StateRef<'a>,
        run: &'a RunView,
        mcp: &'a McpCatalog,
        pictures: &'a HashMap<String, Picture>,
    ) -> BoxFuture<'a, Result<RecoveryPlan, String>>;
}

/// The action capabilities the execution loop needs from its Computer adapter.
pub(crate) trait RunActionRuntime:
    ComputerRuntime + neha_loop::run::Runtime + Send + Sync
{
    /// Returns the Vault values a recovered action's output must be scrubbed with.
    fn recovered_action_values(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<String>, String>> + Send;

    /// Builds the text scrubber for one recovered action's values.
    fn scrubbed<'a>(&'a self, values: &'a [String]) -> impl ActionScrubber + Send + 'a;
}

/// The text scrubber one recovered action uses before its result is recorded.
pub(crate) trait ActionScrubber {
    /// Returns one text with every applicable secret removed.
    fn text(&self, text: &str) -> String;
}

/// The prepared inputs and capabilities one Model execution uses.
pub(crate) struct RunExecution<'a, R> {
    pub(crate) store: &'a ProjectedStore,
    pub(crate) state: crate::state::StateRef<'a>,
    pub(crate) model: &'a ModelClient,
    pub(crate) events: &'a tokio::sync::broadcast::Sender<Event>,
    pub(crate) blobs: &'a Blobs,
    pub(crate) pending: PendingRun,
    pub(crate) history: Vec<neha_loop::Message>,
    pub(crate) continuation: Option<Continuation>,
    pub(crate) resume: Option<Resume>,
    pub(crate) base_usage: neha::usage::Usage,
    pub(crate) recovery: Option<(u32, Option<ActionView>)>,
    pub(crate) offered: OfferedTools,
    pub(crate) runs: &'a RunQueue,
    pub(crate) log: RunLog<'a>,
    pub(crate) reasoning_redactor: &'a dyn ReasoningRedactor,
    pub(crate) runtime: R,
    pub(crate) planner: &'a dyn RunRecoveryPlanner,
    pub(crate) provider_protocol: fn(&ProviderView) -> Result<ProviderProtocol, BotError>,
    pub(crate) meter: Option<Arc<crate::billing::RunUsageMeter>>,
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
pub(crate) fn cache_key_for_run(state: crate::state::StateRef<'_>, run: Id) -> Option<String> {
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
    let digest = crate::blobs::digest(input.as_bytes());

    Some(format!("neha:{}", &digest[..32]))
}

/// Compacts a Chat's history before a run when the projection reaches the
/// Model's threshold.
///
/// The silent turn writes what the Bot has not written down, the summary
/// replaces the oldest span, and the request reads the summary and the text
/// after the cut. A conversation with no span to cut, or one whose summary
/// failed, keeps its whole history: the run goes on either way.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn compact_history(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    log: &RunLog<'_>,
    compactor: &Compactor<'_>,
    pending: &PendingRun,
    offered: &OfferedTools,
    history: Vec<LoopMessage>,
    history_cursors: Vec<crate::bot::run::HistoryCursor>,
    snapshot: &crate::store::read::HistorySnapshot,
) -> (Vec<LoopMessage>, Vec<crate::bot::run::HistoryCursor>) {
    if pending.subagent.is_some() || pending.model.context_limit == 0 {
        return (history, history_cursors);
    }
    let Some(threshold) =
        neha_loop::context_threshold(pending.model.context_limit, pending.model.max_output)
    else {
        return (history, history_cursors);
    };
    let system = LoopMessage::system(prompt_for_with_previews(
        state,
        &pending.bot.name,
        pending.bot.id,
        pending.chat.id(),
        pending.run,
        pending.acting,
        &offered.skills,
        &offered.mcp.prompt_catalog(),
        &offered.unavailable_mcps,
    ));
    if neha_loop::estimate_tokens_with_system(Some(&system), &history, &offered.tools) < threshold {
        return (history, history_cursors);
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
        .map(|view| view.seq);
    let bot_replied = match prior_seq {
        None => true,
        Some(seq) => match store
            .reader()
            .bot_replied_since(crate::store::read::BotReplyQuery {
                chat: pending.chat.id(),
                thread,
                after: seq,
                upto: snapshot.cutoff,
            })
            .await
        {
            Ok(replied) => replied,
            Err(_) => return (history, history_cursors),
        },
    };
    let plan = {
        let Ok(state) = state.read() else {
            return (history, history_cursors);
        };
        compaction_span_from_snapshot(snapshot, &state, Some(pending.message), bot_replied)
    };
    let Some(plan) = plan else {
        return (history, history_cursors);
    };
    // This run attempts one compaction. A summary that fails after a flush
    // that wrote notes leaves the notes in the record and the run with its
    // original history: the loop does not flush the same cut again.
    log.attempted.store(true, Ordering::SeqCst);
    let tainted = super::auto_review::run_tainted(store, state, pending.run).await;
    // The silent turn writes notes first when the Run has not read untrusted
    // external tool output, so the summary can count on them.
    if !tainted {
        log.write_notes(
            compactor,
            &history,
            &offered.tools,
            &offered.mcp.prompt_catalog(),
        )
        .await;
    }
    let Some(summary) = compactor.summarize(&plan.span).await else {
        return (history, history_cursors);
    };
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
        return (history, history_cursors);
    }
    let Ok((snapshot, state)) = load_history_snapshot(store, state, pending.run).await else {
        return (history, history_cursors);
    };
    let history = history_messages_from_snapshot(
        &snapshot,
        &state,
        Some(pending.message),
        &log.parts.prerequisite_evidence,
    );
    let history_cursors =
        crate::bot::run::history_cursors_from_snapshot(&snapshot, Some(pending.message));
    (history, history_cursors)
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
pub(crate) async fn finish_recovered_final(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    events: &tokio::sync::broadcast::Sender<Event>,
    fanout: &FanoutRouter,
    run: &crate::state::RunView,
    text: String,
    succeeded: bool,
    usage: neha::usage::Usage,
    record_step: Option<u32>,
    reply_usage: neha::usage::Usage,
    runs: &RunQueue,
) -> Result<Finished, BotError> {
    // The recovered answer ends a Run whose recorder never ran in this
    // process, so the record rebuilds the taint the end persists.
    let tainted = super::auto_review::run_tainted(store, state, run.id).await;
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
        runs.clear_active_run(run.bot, run.id, run.subagent);
        return Ok(Finished::Cancelled);
    }
    if succeeded {
        let can_finish = state
            .read()
            .map_err(|_| BotError::internal("state lock"))?
            .can_finish_run(run.id);
        if !can_finish {
            // Keep the Bot's execution place: the caller replans and reads
            // the steer at the next request.
            return Ok(Finished::SteersPending);
        }
    }
    if let Some(step) = record_step {
        record_recovered_step(
            store,
            state,
            events,
            fanout,
            run.bot,
            run.acting,
            run.id,
            step,
            reply_usage,
        )
        .await?;
    }
    let usage = state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .finished_usage(run.id, Some(usage));
    let (text, silent) = settle_completion(state, run.id, run.allow_silent, text, succeeded)?;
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
    // A Board Task waits for the Subagents its bound Run spawned. The answer
    // is decided once, here, because only the delivery queue can see both the
    // active child Runs and the finished children still awaiting delivery.
    let subagents_pending = if succeeded {
        super::queue::subagents_pending(store, state, run.id).await?
    } else {
        false
    };
    drafts.push(crate::bot::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        if succeeded {
            crate::state::RunStatus::Succeeded
        } else {
            crate::state::RunStatus::Failed
        },
        message,
        usage,
        (!succeeded).then(|| "the Model returned an empty reply".to_owned()),
        Some(tainted),
        subagents_pending,
    ));
    let confirmation = serde_json::json!({
        "run": run.id,
        "message": run.message,
        "status": if succeeded { "succeeded" } else { "failed" },
        "reply": message,
        "text": text,
        "usage": usage,
    });
    let mut request = AppendRequest::new(Id::new(), format!("recover-final:{}", run.id), drafts);
    if let Some((command, confirmation)) =
        maybe_settle_legacy_command(run.settles_command, run.command, confirmation)
    {
        request = request.with_confirmation(command, confirmation);
    }
    store
        .append(request)
        .await
        .map_err(BotError::from_store_error)?;
    runs.clear_active_run(run.bot, run.id, run.subagent);
    Ok(Finished::Completed(Vec::new()))
}

/// Writes the wait one standing-aside run records.
///
/// The event is the record's bookmark for the resume: it names the run and
/// why it waited, and a takeover request carries the sentence a User reads.
/// No action is recorded for the one the run stood before.
pub(crate) async fn record_standing_aside(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Event>,
    _fanout: &FanoutRouter,
    pending: &PendingRun,
    reason: &Yield,
    skipped: &[neha::record::SkippedCall],
) -> Result<(), BotError> {
    let (wait_reason, text) = match reason {
        Yield::Control => (neha::record::RunWaitReason::Control, Value::Null),
        Yield::Takeover { reason } => {
            (neha::record::RunWaitReason::Takeover, json!(reason.clone()))
        }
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
pub(crate) async fn finish_completion(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    pending: &PendingRun,
    outcome: RunOutcome,
    runs: &RunQueue,
    tainted: Option<bool>,
) -> Result<Finished, BotError> {
    let (text, usage, succeeded) = match outcome {
        RunOutcome::Reply {
            text,
            usage,
            succeeded,
        } => (text, usage, succeeded),
        RunOutcome::Waiting { .. } => {
            runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
            return Ok(Finished::Waiting);
        }
        RunOutcome::StandingAside { .. } => {
            runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
            return Ok(Finished::Waiting);
        }
        RunOutcome::Cancelled => {
            runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
            return Ok(Finished::Cancelled);
        }
        RunOutcome::Draining => {
            runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
            return Ok(Finished::Draining);
        }
    };
    // The end is recorded under the Bot's gate: a stop that recorded its end
    // first leaves this run nothing to write.
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
        return Ok(Finished::Cancelled);
    }
    // The same guard as recovery: a successful answer may end the Run only
    // once every steer it carried has been read. A steer that landed while the
    // final request was in flight leaves the Run working; the caller starts
    // the next step with it.
    if succeeded {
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
    let (text, silent) =
        settle_completion(state, pending.run, pending.allow_silent, text, succeeded)?;
    let silent = silent || pending.subagent.is_some();
    // A Board Task waits for the Subagents its bound Run spawned; only the
    // natural end of the Run decides that once, and the end record carries it.
    let subagents_pending = if succeeded {
        super::queue::subagents_pending(store, state, pending.run).await?
    } else {
        false
    };
    let (drafts, result) = completion_drafts(
        state,
        pending,
        text,
        usage,
        succeeded,
        silent,
        tainted,
        subagents_pending,
    )?;
    let completion = BotError::append(
        store,
        Id::new(),
        format!("run.finish:{}", pending.run),
        drafts,
        None,
        maybe_settle_legacy_command(pending.settles_command, pending.command, result),
    )
    .await?;
    runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);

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
///    silent answer and with no visible side effect.
fn settle_completion(
    state: crate::state::StateRef<'_>,
    run: Id,
    allow_silent: bool,
    text: String,
    succeeded: bool,
) -> Result<(String, bool), BotError> {
    if !succeeded {
        return Ok((text, false));
    }
    let state = state.read().map_err(|_| BotError::internal("state lock"))?;
    if state.run_handed_off_without_later_steer(run) {
        return Ok((String::new(), true));
    }
    let may_end_silently = allow_silent
        && !state.run_addressed_by_steer(run)
        && !state.run_has_visible_side_effect(run);
    // An empty reply has nothing to post: it stays silent only while the
    // record still permits silence. The loop already fails an empty reply on a
    // Run that must answer; this is the recovered final's own guard.
    if text.trim().is_empty() {
        if may_end_silently {
            return Ok((String::new(), true));
        }
        return Err(BotError::invalid_argument(
            "the Model returned an empty reply",
        ));
    }
    Ok(
        match neha_loop::silent::classify_final_reply(&text, may_end_silently) {
            neha_loop::silent::FinalReply::Silent => (String::new(), true),
            neha_loop::silent::FinalReply::Prose(text)
            | neha_loop::silent::FinalReply::Sentinel(text) => (text, false),
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn completion_drafts(
    state: crate::state::StateRef<'_>,
    pending: &PendingRun,
    text: String,
    usage: neha::usage::Usage,
    succeeded: bool,
    silent: bool,
    tainted: Option<bool>,
    subagents_pending: bool,
) -> Result<(Vec<EventDraft>, Value), BotError> {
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
    // A Run that ends in failure leaves no child lane of its Board Task
    drafts.push(crate::bot::run::finish_run(
        pending.bot.id,
        pending.acting,
        pending.run,
        status,
        reply_id,
        usage,
        (!succeeded).then(|| text.clone()),
        tainted,
        subagents_pending,
    ));
    let result = json!({
        "run": pending.run,
        "message": pending.message,
        "status": status,
        "reply": reply_id,
        "silent": silent,
        "text": text,
        "usage": usage,
    });

    Ok((drafts, result))
}

/// Constructs the final Bot Message for both live completion and recovery.
fn final_message_draft(
    state: crate::state::StateRef<'_>,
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
        let standing =
            viewed.is_some_and(|run| run.origin == neha::record::RunOrigin::StandingWork);
        // Board replies address the Thread's members just like Group replies.
        let mentions =
            if crate::state::StateAccess::is_threaded_container(&*state, chat) && !standing {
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
pub(crate) fn bot_environment(
    state: crate::state::StateRef<'_>,
    runtime: &SharedRuntime,
    pending: &PendingRun,
    workers: bool,
    links: &ComputerLinks,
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
    let Some(url) = runtime
        .lock()
        .map_err(|_| BotError::internal("runtime state lock"))?
        .url
        .clone()
    else {
        return Ok(Vec::new());
    };
    // The mint answers none for a run that ended between the pump's start and
    // here, so a stopped run never hands its shell a credential.
    let Some(token) = runtime
        .lock()
        .map_err(|_| BotError::internal("runtime state lock"))?
        .issue_run_token(
            &state,
            crate::state::BotToken {
                bot: pending.bot.id,
                chat: pending.chat.id(),
                run: pending.run,
                acting: pending.acting,
                subagent: pending.subagent,
                expires: std::time::Instant::now() + crate::state::BOT_TOKEN_TTL,
            },
        )
    else {
        return Ok(Vec::new());
    };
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
        std::env::var("NEHA_BOT_SPACE_URL").unwrap_or(url)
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
pub(crate) fn run_access(
    access: &crate::state::AccessView,
    cwd: Option<&str>,
) -> neha_computer::channel::AccessFrame {
    let mut write_roots = access.grants.clone();
    if !access.full_access
        && access.cwd_writable
        && let Some(cwd) = cwd
    {
        write_roots.push(cwd.to_owned());
    }

    neha_computer::channel::AccessFrame {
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
pub(crate) async fn record_recovered_step(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Event>,
    _fanout: &FanoutRouter,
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
pub(crate) async fn verify_recovered_action<R: neha_computer::ComputerRuntime>(
    runtime: &R,
    action: &crate::state::ActionView,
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
pub(crate) fn unrecoverable_action_reply(detail: &str) -> String {
    format!(
        "I stopped while an action was running. Its result is unknown: {detail}. I did not run it again."
    )
}

/// Records the verified result of one action that started before a stop.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_recovered_action<S: ActionScrubber + Send>(
    store: &ProjectedStore,
    _state: crate::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Event>,
    _fanout: &FanoutRouter,
    pending: &PendingRun,
    action: &crate::state::ActionView,
    output: String,
    error: Option<String>,
    status: RecordedActionStatus,
    scrubbed: S,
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
                "output": scrubbed.text(&output),
                "truncated": false,
                "omitted_bytes": 0,
                "error": error.map(|error| scrubbed.text(&error)),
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
pub(crate) async fn load_resume_continuation(
    store: &dyn crate::store::RecordBackend,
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
    history_cursors: Vec<crate::bot::run::HistoryCursor>,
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
async fn steered_continuation(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    blobs: &Blobs,
    pending: &PendingRun,
    mcp: &McpCatalog,
    planner: &dyn RunRecoveryPlanner,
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
    let pictures = replay_pictures(blobs, &current).await;
    let plan = planner
        .prepare_recovery(store, state, &current, mcp, &pictures)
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
    load_resume_continuation(&store.record(), pending.run, &mut resume).await?;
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
pub(crate) async fn recorded_pictures(
    blobs: &Blobs,
    run: &crate::state::RunView,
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
            && let Some(picture) = recorded_picture(digest, bytes)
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
fn recorded_picture(digest: &str, bytes: Vec<u8>) -> Option<Picture> {
    if crate::blobs::digest(&bytes) != digest {
        return None;
    }

    neha_computer::picture::from_jpeg(bytes)
}

/// Loads the pictures a replay may forward to a run's Model.
///
/// The Model adapter owns the capability check: it receives the same live and
/// replayed pictures, drops pixels for a non-vision Model, and appends the
/// actionable text note to that result. Filtering here would lose the fact
/// that a picture was omitted before the adapter could explain it.
pub(crate) async fn replay_pictures(
    blobs: &Blobs,
    run: &crate::state::RunView,
) -> HashMap<String, Picture> {
    recorded_pictures(blobs, run).await
}

/// The largest description and schema the Space accepts from one tool.
pub(crate) const MAX_MCP_DESCRIPTION_BYTES: usize = 16 * 1024;
pub(crate) const MAX_MCP_SCHEMA_BYTES: usize = 64 * 1024;

/// Whether a server's tool declaration fits what a Model call can carry.
///
/// One server's malformed declaration must not make every model request
/// invalid: the tool is left out, and the rest keeps working.
pub(crate) fn mcp_declaration_fits(tool: &crate::mcp::McpTool) -> bool {
    !tool.name.is_empty()
        && tool.name.len() <= 256
        && tool.description.len() <= MAX_MCP_DESCRIPTION_BYTES
        && tool.input_schema.is_object()
        // A provider requires object-shaped function arguments; a schema of
        // another shape would make every request of the run invalid.
        && tool.input_schema.get("type").and_then(Value::as_str) == Some("object")
        && serde_json::to_vec(&tool.input_schema)
            .is_ok_and(|schema| schema.len() <= MAX_MCP_SCHEMA_BYTES)
}

/// Builds the compiled secret set covering one MCP server's credential,
/// address, and configured headers.
pub(crate) fn server_secret_set(
    credential: &crate::mcp::ResolvedMcpCredential,
    server: &crate::state::McpServerView,
) -> crate::vault::SecretSet {
    let mut builder = crate::vault::SecretSet::builder();
    crate::vault::add_connection(
        &mut builder,
        credential.token(),
        server.url.as_deref(),
        server.headers.values().map(String::as_str),
    );
    builder.extend_secrets(credential.redactions());
    builder.build()
}

/// Whether a tool declaration would carry a credential or connection secret
/// into a Model request or listing.
///
/// Checked across name, description, `ui://` URI, and decoded input schema in
/// plain, encoded, and base64 forms through [`crate::vault::SecretSet`].
pub(crate) fn declaration_carries(
    tool: &crate::mcp::McpTool,
    secrets: &crate::vault::SecretSet,
) -> bool {
    if secrets.is_empty() {
        return false;
    }
    secrets.contains_in_text(&tool.name)
        || secrets.contains_in_base64(&tool.name)
        || secrets.contains_in_text(&tool.description)
        || secrets.contains_in_base64(&tool.description)
        || tool
            .ui_resource
            .as_deref()
            .is_some_and(|uri| secrets.contains_in_text(uri) || secrets.contains_in_base64(uri))
        || secrets.contains_in_json(&tool.input_schema)
}

/// Whether one run offers the screen tools.
///
/// A Bot drives an isolated Hosted desktop. Its Model must read images.
///
/// `model` is the Model the run calls, never the Bot's current choice: a
/// change between building the offer and selecting the adapter cannot hand
/// screens to a Model that cannot read one.
pub(crate) fn screens_offered_in(
    model: &ModelView,
    computer: &ComputerView,
    links: &ComputerLinks,
) -> bool {
    links.offers_screen(computer.id, &computer.kind) && model.reads_images
}

/// The model tool family permitted on the run's Computer.
#[derive(Clone, Copy, Default)]
pub(crate) enum ScreenOffer {
    #[default]
    None,
    Hosted {
        takeover: bool,
    },
    Local {
        apps: bool,
        takeover: bool,
    },
}

pub(crate) fn screens_offered(
    state: crate::state::StateRef<'_>,
    pending: &crate::bot::run::PendingRun,
    links: &ComputerLinks,
) -> ScreenOffer {
    let Ok(state) = state.read() else {
        return ScreenOffer::None;
    };
    match state.computers.get(&pending.computer) {
        Some(view) if view.kind == "local" => ScreenOffer::Local {
            apps: links.offers_apps(view, pending.acting),
            takeover: pending.bot.owner == pending.acting
                && pending.acting == view.owner
                && matches!(pending.chat, crate::state::ConversationView::Chat(_))
                && links.supports_local_control(view.id),
        },
        Some(view) if screens_offered_in(&pending.model, view, links) => ScreenOffer::Hosted {
            takeover: pending.bot.owner == pending.acting,
        },
        _ => ScreenOffer::None,
    }
}

/// The tools a run offers: the built-in ones, a skill's, and a server's.
pub(crate) struct OfferedTools {
    pub(crate) tools: Vec<neha_loop::ToolSpec>,
    pub(crate) skills: String,
    pub(crate) mcp: ToolCatalog,
    /// Enabled servers whose tools discovery could not read.
    ///
    /// The Model reads their names and fixed reasons so a revoked mailbox
    /// authorization becomes "reconnect it in Plugins", never "I have no such
    /// tool". The list carries no address, header, token, or upstream text.
    pub(crate) unavailable_mcps: Vec<UnavailableMcp>,
}

/// One enabled MCP server a Run could not use, and the fixed reason why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnavailableMcp {
    /// The server's name, which holds letters, digits, and `-` only.
    pub(crate) server_name: String,
    /// `auth_required`, `unreachable`, `failed`, or a deployment refusal.
    pub(crate) reason: &'static str,
}

/// One successful server discovery and the credential it used.
#[derive(Debug)]
pub(crate) struct DiscoveredMcpTools {
    /// The tools the server made public to the Model.
    pub(crate) tools: Vec<crate::mcp::McpTool>,
    /// The acting User's credential, or the Space's when they have none.
    pub(crate) credential: crate::mcp::ResolvedMcpCredential,
}

/// The fixed class of one failed server discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpDiscoveryFailure {
    /// The server refused the credential.
    AuthRequired,
    /// The server could not be reached or did not answer in time.
    Unreachable,
    /// The launch configuration or the server's answer was unusable.
    Failed,
    /// The deployment refuses this transport with an actionable fixed reason.
    Refused(&'static str),
}

impl McpDiscoveryFailure {
    /// The fixed reason a client may read.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::AuthRequired => "auth_required",
            Self::Unreachable => "unreachable",
            Self::Failed => "failed",
            Self::Refused(reason) => reason,
        }
    }
}

/// Maps one credential resolution failure to the closed discovery vocabulary.
fn credential_discovery_failure(error: crate::mcp::McpCredentialError) -> McpDiscoveryFailure {
    match error {
        crate::mcp::McpCredentialError::AuthRequired => McpDiscoveryFailure::AuthRequired,
        crate::mcp::McpCredentialError::Unreachable => McpDiscoveryFailure::Unreachable,
        crate::mcp::McpCredentialError::Failed | crate::mcp::McpCredentialError::Corrupt => {
            McpDiscoveryFailure::Failed
        }
    }
}

/// Opens one HTTP MCP server and lists its tools.
async fn http_tools(
    url: &str,
    credential: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
    security: crate::config::SecurityPolicy,
) -> Result<Vec<crate::mcp::McpTool>, crate::mcp::McpError> {
    let mut client = crate::mcp::McpClient::new(url, credential, security)?.with_headers(headers);
    client.open().await?;
    client.tools().await
}

/// Classifies one stdio process or protocol failure for tool discovery.
fn stdio_discovery_failure(error: crate::stdio::StdioError) -> McpDiscoveryFailure {
    match error {
        crate::stdio::StdioError::Unreachable(_) => McpDiscoveryFailure::Unreachable,
        crate::stdio::StdioError::Unusable(_)
        | crate::stdio::StdioError::SandboxUnavailable(_)
        | crate::stdio::StdioError::Protocol(_) => McpDiscoveryFailure::Failed,
    }
}

/// Whether one declaration is safe and valid for a run's Model request.
///
/// Both a Run's tool offer and the command that shows a server's tools use this
/// one rule, so a tool hidden from a Model never appears in the command either,
/// and neither the credential nor the server's address/headers can slip into a
/// Model prompt.
pub(crate) fn mcp_tool_fits_run(
    tool: &crate::mcp::McpTool,
    secrets: &crate::vault::SecretSet,
) -> bool {
    mcp_declaration_fits(tool) && !declaration_carries(tool, secrets)
}

/// Discovers one server's tools with the same transport, deadline, credential,
/// and sandbox rules a Run uses.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn discover_server_tools(
    state: crate::state::StateRef<'_>,
    local_plugins: Option<&LocalPluginRoot>,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    server: &crate::state::McpServerView,
    capabilities: &dyn RunMcpCapabilities,
) -> Result<DiscoveredMcpTools, McpDiscoveryFailure> {
    const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    match server.transport() {
        McpTransport::StreamableHttp => {
            // The acting User's credential wins; the Space's answers otherwise.
            // A server with neither is still discovered anonymously.
            let mut credential = capabilities
                .selected_mcp_credential(secrets, server.server, acting)
                .await
                .map_err(credential_discovery_failure)?;
            let url = server.url.as_deref().ok_or(McpDiscoveryFailure::Failed)?;
            // A lazy-auth server answers the handshake and tool list
            // anonymously but refuses every call. Read the one declaration
            // that separates it from an optional-auth public server before
            // exposing its tools to the model.
            if credential.token().is_none()
                && crate::mcp::anonymous_requires_sign_in(
                    server,
                    capabilities.deployment_oauth_clients(),
                )
            {
                return Err(McpDiscoveryFailure::AuthRequired);
            }
            let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
            let classify = |error: crate::mcp::McpError| match error {
                crate::mcp::McpError::NotConnected { .. } => McpDiscoveryFailure::AuthRequired,
                crate::mcp::McpError::Unreachable(_) => McpDiscoveryFailure::Unreachable,
                crate::mcp::McpError::Protocol(_) => McpDiscoveryFailure::Failed,
            };
            let listed = tokio::time::timeout_at(
                deadline,
                http_tools(
                    url,
                    credential.token(),
                    &server.headers,
                    capabilities.security(),
                ),
            )
            .await;
            let tools = match listed {
                Ok(Ok(list)) => list,
                // A token the server refused may be revoked before its recorded
                // expiry: refresh once and retry the handshake once.
                Ok(Err(crate::mcp::McpError::NotConnected { status: 401 }))
                    if credential.is_oauth() =>
                {
                    let refreshed = crate::mcp::refresh_after_rejection(
                        secrets,
                        capabilities.oauth(),
                        server.server,
                        acting,
                        capabilities.security(),
                        capabilities.deployment_oauth_clients(),
                        &credential,
                    )
                    .await
                    .map_err(credential_discovery_failure)?;
                    let retried = tokio::time::timeout_at(
                        deadline,
                        http_tools(
                            url,
                            refreshed.token(),
                            &server.headers,
                            capabilities.security(),
                        ),
                    )
                    .await;
                    match retried {
                        Ok(Ok(list)) => {
                            credential = refreshed;
                            list
                        }
                        Ok(Err(error)) => return Err(classify(error)),
                        Err(_) => return Err(McpDiscoveryFailure::Unreachable),
                    }
                }
                Ok(Err(error)) => return Err(classify(error)),
                Err(_) => return Err(McpDiscoveryFailure::Unreachable),
            };
            Ok(DiscoveredMcpTools { tools, credential })
        }
        McpTransport::Stdio => {
            // The Package fetch and extraction share the discovery budget with
            // the process, handshake, and tool listing.
            let listed = tokio::time::timeout(DISCOVERY_TIMEOUT, async {
                let spec = capabilities
                    .stdio_spec(state, local_plugins, secrets, bot, acting, server)
                    .await
                    .map_err(|reason| {
                        if reason == crate::mcp::STDIO_REFUSAL {
                            McpDiscoveryFailure::Refused(crate::mcp::STDIO_REFUSAL)
                        } else {
                            McpDiscoveryFailure::Failed
                        }
                    })?;
                let credential =
                    crate::mcp::ResolvedMcpCredential::static_token(spec.credential.clone());
                let mut client = crate::stdio::StdioClient::start(spec)
                    .await
                    .map_err(stdio_discovery_failure)?;
                client.open().await.map_err(stdio_discovery_failure)?;
                let tools = client.tools().await.map_err(stdio_discovery_failure)?;
                Ok::<_, McpDiscoveryFailure>((tools, credential))
            })
            .await;
            let (tools, credential) = match listed {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(McpDiscoveryFailure::Unreachable),
            };
            Ok(DiscoveredMcpTools { tools, credential })
        }
    }
}

/// Builds the tools one run offers, reading each enabled server's tool list.
///
/// A server that cannot answer keeps its tools out of the run and leaves every
/// other server and skill usable: a broken integration never breaks the Bot.
///
/// Discovery speaks to every enabled server the Bot may call, with the
/// credential it finds. An HTTP server gets it as a bearer and the headers the
/// package configures; a stdio server is started with the Vault's credential,
/// when there is one, and the package's launch configuration. The headers are
/// validated, non-secret package data, so they are sent whatever the credential
/// is; the tools are still offered without one, so an anonymous server can be
/// called, and a personal credential that cannot be read stops discovery
/// instead of falling back to the Space's.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn discover_tools(
    state: crate::state::StateRef<'_>,
    local_plugins: Option<&LocalPluginRoot>,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    screens: ScreenOffer,
    run: Option<Id>,
    chat: Option<Id>,
    mcp: &dyn RunMcpCapabilities,
) -> OfferedTools {
    let (mut tools, skills) =
        run_tools_and_skills(state, bot, acting, instructions_only, screens, run, chat);
    // A Primary Bot loads the Space-management tools from the built-in
    // `neha` group; a Subagent never gets that group, even under a Primary
    // Bot parent. Both the authority and the Run's lane decide.
    let manages_space = run_may_manage_space(state, bot, acting, run);
    let servers: Vec<crate::state::McpServerView> = match state.read() {
        Ok(state) => state.mcps_of(bot, acting).into_iter().cloned().collect(),
        Err(_) => Vec::new(),
    };
    // Servers are discovered together, and each discovery gets one budget:
    // a server that pages or stalls cannot keep the Model waiting behind it.
    let discovered = futures_util::future::join_all(servers.into_iter().map(|server| async move {
        let found =
            discover_server_tools(state, local_plugins, secrets, bot, acting, &server, mcp).await;
        (server, found)
    }))
    .await;
    let mut found = Vec::new();
    let mut unavailable_mcps = Vec::new();
    for (server, result) in discovered {
        let discovered = match result {
            Ok(discovered) => discovered,
            Err(failure) => {
                crate::metrics::install().mcp_discovery_failure(match server.transport() {
                    McpTransport::StreamableHttp => "http",
                    McpTransport::Stdio => "stdio",
                });
                unavailable_mcps.push(UnavailableMcp {
                    server_name: server.name.clone(),
                    reason: failure.reason(),
                });
                continue;
            }
        };
        let secrets = server_secret_set(&discovered.credential, &server);
        for tool in discovered.tools {
            // A server may hide a tool from the Model while an app still calls
            // it: only a tool the Model sees becomes part of the run's offer.
            if !tool.model_visible || !mcp_tool_fits_run(&tool, &secrets) {
                continue;
            }
            let description = tool.description.clone();
            found.push(ExposedMcpTool {
                model_name: String::new(),
                server: server.server,
                server_name: server.name.clone(),
                tool: tool.name,
                description,
                input_schema: tool.input_schema,
                ui_resource: tool.ui_resource,
                read_only_hint: tool.read_only_hint,
                destructive_hint: tool.destructive_hint,
            });
        }
    }
    let mut catalog = McpCatalog::build(found);
    if manages_space {
        catalog = catalog.with_neha_group();
    }
    // A large MCP catalog is loaded on demand: the Run gets the loader and a
    // compact prompt catalog instead of every schema up front. A direct MCP
    // catalog stays in the offer; a built-in `neha` group always loads on
    // demand, so the Run gets the loader beside the direct schemas.
    if catalog.is_on_demand() {
        tools.push(neha_loop::tools::load_tools_spec());
    } else {
        tools.extend(catalog.specs());
        if catalog.needs_loader() {
            tools.push(neha_loop::tools::load_tools_spec());
        }
    }
    append_recorded_space_management(state, run, manages_space, &mut tools);
    let mcp = catalog;

    OfferedTools {
        tools,
        skills,
        mcp,
        unavailable_mcps,
    }
}

/// Whether one Run may load the built-in `neha` Space-management group.
///
/// Only the acting User's Primary Bot may manage the Space, and a Subagent
/// never gets the group even when its parent Bot is the Primary Bot.
fn run_may_manage_space(
    state: crate::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    run: Option<Id>,
) -> bool {
    state
        .read()
        .map(|state| {
            state.manages_space(bot, acting)
                && run
                    .and_then(|run| state.runs.get(&run))
                    .is_none_or(|view| view.subagent.is_none())
        })
        .unwrap_or(false)
}

/// Offers the Space-management schemas a legacy resumed Run still names.
///
/// Upgrading a Space can leave an in-flight Run with a reply or pending
/// Approval for a `space_*` call recorded before `load_tools` existed. Such a
/// Run has no `load_tools` history, so `restore_loaded_tools` cannot restore
/// those schemas. It gets exactly the recorded Space tools its record names,
/// once, at the end of its offer, and only while it may manage the Space and
/// is not a Subagent. A Run with `load_tools` history is a current Run:
/// `restore_loaded_tools` alone rebuilds the subset it loaded, in load order.
fn append_recorded_space_management(
    state: crate::state::StateRef<'_>,
    run: Option<Id>,
    manages_space: bool,
    tools: &mut Vec<neha_loop::ToolSpec>,
) {
    if !manages_space {
        return;
    }
    let Some(run) = run else {
        return;
    };
    let Ok(state) = state.read() else {
        return;
    };
    let mut loader_history = false;
    let mut recorded: Vec<String> = Vec::new();
    for reply in state.run_replies(run) {
        for call in &reply.calls {
            // A refused call never ran and was never offered a schema. A
            // hallucinated Space call in a new Run must not become legacy
            // history that bypasses `load_tools` after a pause or restart.
            if call.refused.is_some() {
                continue;
            }
            if call.server.is_some() {
                continue;
            }
            if call.tool == neha_loop::tools::LOAD_TOOLS {
                loader_history = true;
            }
            if neha_loop::tools::is_space_management(&call.tool) {
                recorded.push(call.tool.clone());
            }
        }
    }
    if loader_history || recorded.is_empty() {
        return;
    }
    let specs = neha_loop::tools::space_management_specs();
    for name in recorded {
        if let Some(spec) = specs.iter().find(|spec| spec.name == name)
            && !tools.iter().any(|known| known.name == spec.name)
        {
            tools.push(spec.clone());
        }
    }
}

/// Appends the tools a Run loaded before a wait or a restart.
///
/// Each `load_tools` answer records the model-facing or built-in names it
/// loaded, so a resumed Run rebuilds those schemas from the unified catalog
/// before it continues. Answers replay in the order the Model asked for them,
/// a tool the catalog no longer offers is skipped instead of failing the Run,
/// and the tool list grows only at its end.
pub(crate) fn restore_loaded_tools(
    state: crate::state::StateRef<'_>,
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
    for (reply_index, reply) in state.run_replies(run).iter().enumerate() {
        for (call_index, call) in reply.calls.iter().enumerate() {
            order
                .entry((reply.step, call.call.as_str()))
                .or_insert((reply_index, call_index));
            if call.server.is_none() && neha_loop::tools::is_load_tools(&call.tool) {
                loaded_calls.insert((reply.step, call.call.as_str()));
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
        for name in loaded.iter().filter_map(|name| name.as_str()) {
            let Some(tool) = mcp.resolve(name) else {
                continue;
            };
            let spec = tool.spec();
            if tools.iter().any(|known| known.name == spec.name) {
                continue;
            }
            tools.push(spec);
        }
    }
}

/// The runtime a run works on.
///
/// The loop needs one type whatever the Computer is, so this enum forwards to
/// the managed runtime, the real Computer's channel, or the Space's own SSH
/// client.
pub(crate) enum RunRuntime {
    /// A workspace inside the Space.
    Managed(LocalRuntime),
    /// A Bot's folder on a real Computer, across its channel.
    Remote(RemoteRuntime),
    /// An SSH Computer, dialed by this process and never through a channel.
    Ssh(SshRuntime),
}

/// Builds the runtime one Run's actions use on an SSH Computer.
///
/// The Run's working directory, when it names one, is the remote base
/// directory; otherwise the Computer's recorded workspace is. A Computer whose
/// recorded settings cannot be read fails here, before any action reaches a
/// host this process cannot identify.
///
/// The settings and the generation come from one
/// [`SshPool::consistent`](crate::ssh::SshPool::consistent) snapshot: taking
/// them in two steps would let a settings change land between them and leave a
/// runtime that believes the old settings are current. The returned generation
/// is the one the runtime holds, for a caller that caches the runtime by
/// generation.
pub(crate) async fn ssh_runtime(
    pool: Arc<SshPool>,
    state: crate::state::StateRef<'_>,
    computer: Id,
    cwd: Option<&str>,
    timeout: std::time::Duration,
) -> Result<(RunRuntime, u64), String> {
    // The settings and the credential a dial reads must belong to the same
    // moment, and this snapshot's generation must be that moment's: otherwise
    // an update could land between the two reads and the runtime would hold
    // the old settings while claiming the new generation.
    let ((config, workspace), generation) = pool
        .consistent(computer, || async {
            let view = state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?
                .computers
                .get(&computer)
                .cloned()
                .ok_or_else(|| "the SSH Computer does not exist".to_owned())?;
            let config = view
                .ssh
                .ok_or_else(|| "the SSH Computer's connection settings are missing".to_owned())?;

            Ok((config, view.workspace))
        })
        .await?;
    let target = SshTarget {
        computer,
        config,
        workspace,
    };
    let runtime = SshRuntime::new(
        pool,
        target,
        generation,
        timeout,
        neha_computer::picture::encode_image,
    );
    let runtime = match cwd {
        Some(cwd) => runtime.with_working_dir(cwd),
        None => runtime,
    };

    Ok((RunRuntime::Ssh(runtime), generation))
}

impl RunRuntime {
    /// Returns why nothing more may run on this Run's Computer.
    ///
    /// An SSH Computer keeps the settings and credential its Run started with,
    /// but the owner may change them while the Run works. The pool's generation
    /// then moved past the runtime's snapshot, and an action dispatched now
    /// would reach a host under settings this Run never agreed to. The dispatch
    /// checks here before it sends anything, so the refusal never dials.
    pub(crate) fn stale_reason(&self) -> Option<String> {
        match self {
            Self::Ssh(runtime) => runtime
                .is_stale()
                .then(|| crate::ssh::CHANGED_AFTER_START.to_owned()),
            Self::Managed(_) | Self::Remote(_) => None,
        }
    }

    /// The digest of the SSH settings this runtime holds, when it acts on an
    /// SSH Computer.
    ///
    /// An approval card records the digest of each SSH Computer it was
    /// written for. Dispatch compares that record with the runtime it bound —
    /// the one the action will actually use — so a card whose Computer changed
    /// while it waited cannot read from or write to another machine. A Local
    /// or Hosted Computer has its own fence and no digest.
    pub(crate) fn ssh_settings_digest(&self) -> Option<String> {
        match self {
            Self::Ssh(runtime) => Some(runtime.settings_digest()),
            Self::Managed(_) | Self::Remote(_) => None,
        }
    }

    /// Binds this runtime's Computer before a caller re-checks the Run.
    ///
    /// A Managed Computer already runs in this process. A Remote one may bind
    /// its channel lazily, so the checks that decide whether a frame may leave
    /// run after this and name the machine that will receive it.
    pub(crate) async fn bind(&self) -> Result<(), String> {
        match self {
            Self::Managed(_) => Ok(()),
            Self::Remote(runtime) => runtime.bind().await,
            // An SSH Computer is dialed as the frame is sent, not bound ahead.
            Self::Ssh(_) => Ok(()),
        }
    }

    /// Serves one managed process call on this Computer.
    ///
    /// A managed Computer runs its sessions inside this process; a real one
    /// sends the call over its channel. The stop carries the Computer cursors
    /// the Space stopped reading at, so a session's last output still reaches
    /// the Model.
    ///
    /// `authorize` has the last word before a frame enters the channel's
    /// queue. A managed Computer queues nothing: its call follows the
    /// caller's own check with nothing awaiting in between.
    pub(crate) async fn process(
        &self,
        bot: Id,
        run: Id,
        call: neha_computer::ProcessCall,
        cursors: neha_computer::local::ProcessCursors,
        authorize: impl FnMut() -> Option<String> + Send,
    ) -> neha_computer::ActionResult {
        match self {
            Self::Managed(runtime) => runtime.process(bot, run, call, cursors).await,
            Self::Remote(runtime) => runtime.process(run, call, cursors, authorize).await,
            Self::Ssh(_) => neha_computer::ActionResult::failed(
                "an SSH Computer does not run managed process sessions; run them on a Computer this Space hosts"
                    .to_owned(),
            ),
        }
    }

    /// Replaces the environment the next action sees.
    ///
    /// The Vault is resolved per action, so an entry the User removes while the
    /// Bot works stops arriving at the next one. An SSH Computer receives no
    /// environment at all: its host never holds the Space's token, and a
    /// credential is never handed to a machine the Space cannot fence.
    pub(crate) fn set_env(&self, env: Vec<(String, String)>) {
        match self {
            Self::Managed(runtime) => runtime.set_env(env),
            Self::Remote(runtime) => runtime.set_env(env),
            Self::Ssh(_) => {}
        }
    }

    /// Replaces the secret files the next action receives.
    ///
    /// The Space never writes these bytes itself: the Computer receives them
    /// with the action and lands them in its own sandbox, then removes them when
    /// the action ends. An SSH Computer receives none: there is no sandbox on
    /// its host that could remove them after the action.
    pub(crate) fn set_secret_files(&self, files: Vec<(String, String)>) {
        match self {
            Self::Managed(runtime) => runtime.set_secret_files(files),
            Self::Remote(runtime) => runtime.set_secret_files(files),
            Self::Ssh(_) => {}
        }
    }
}

impl RunRuntime {
    /// Runs one action, naming the screen generation a screen-input action was
    /// decided from.
    ///
    /// The generation reaches a real Computer's channel; a Computer the Space
    /// runs in its own process has no screen to judge it against.
    #[allow(clippy::manual_async_fn)]
    pub(crate) fn execute_screen(
        &self,
        action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            let started = std::time::Instant::now();
            let result = match self {
                Self::Managed(runtime) => runtime.execute(action).await,
                Self::Remote(runtime) => runtime.execute_at(action, screen_generation).await,
                // An SSH Computer has no screen, so no generation can judge
                // its actions: the runtime refuses every screen action.
                Self::Ssh(runtime) => runtime.execute(action).await,
            };
            crate::metrics::install().action(
                &format!("{:?}", result.status).to_lowercase(),
                started.elapsed().as_secs_f64(),
            );
            result
        }
    }
}

impl ComputerRuntime for RunRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_screen(action, None)
    }

    fn take_picture(&self) -> Option<neha_computer::Picture> {
        match self {
            Self::Managed(runtime) => runtime.take_picture(),
            Self::Remote(runtime) => runtime.take_picture(),
            Self::Ssh(runtime) => runtime.take_picture(),
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let path = path.to_owned();
        async move {
            match self {
                Self::Managed(runtime) => runtime.read_bytes(&path).await,
                Self::Remote(runtime) => runtime.read_bytes(&path).await,
                Self::Ssh(runtime) => runtime.read_bytes(&path).await,
            }
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send {
        let path = path.to_owned();
        async move {
            match self {
                Self::Managed(runtime) => runtime.write_bytes(&path, bytes).await,
                Self::Remote(runtime) => runtime.write_bytes(&path, bytes).await,
                Self::Ssh(runtime) => runtime.write_bytes(&path, bytes).await,
            }
        }
    }
}

/// Returns the confirmation a historical Run still writes for its command.
///
/// A record written before the Chat sends stopped settling their commands has
/// `settles_command: true`; a new send writes `false` and settles at append.
/// Keeping the old path here lets an in-flight old command drain without
/// blocking a retry.
pub(crate) fn maybe_settle_legacy_command(
    settles_command: bool,
    command: Id,
    confirmation: Value,
) -> Option<(Id, Value)> {
    settles_command.then_some((command, confirmation))
}

#[cfg(any(test, feature = "test-support"))]
type WaitPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(any(test, feature = "test-support"))]
static WAIT_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, WaitPause>>> =
    std::sync::Mutex::new(None);

/// Installs a pause after a run stood aside and before its wait is recorded;
/// returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_wait_before_record_for_test(bot: Id) -> WaitPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    WAIT_PAUSES
        .lock()
        .expect("wait pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(bot, pause.clone());
    pause
}

#[cfg(any(test, feature = "test-support"))]
static RECOVERED_FINAL_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, WaitPause>>> =
    std::sync::Mutex::new(None);

/// Installs a pause after a recovered final answer is planned and before its
/// gated end is written; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_recovered_final_for_test(bot: Id) -> WaitPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    RECOVERED_FINAL_PAUSES
        .lock()
        .expect("recovered final pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(bot, pause.clone());
    pause
}

/// Waits before a recovered final answer's end is written, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn pause_recovered_final(bot: Id) {
    let pause = RECOVERED_FINAL_PAUSES
        .lock()
        .expect("recovered final pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&bot));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Waits before a run records its wait, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_wait_before_record(bot: Id) {
    let pause = WAIT_PAUSES
        .lock()
        .expect("wait pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&bot));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Finishes a recovered continuation that cannot continue.
///
/// A failure ends the Run even with a pending steer, so `SteersPending` here
/// is an internal inconsistency rather than a reason to keep running.
async fn finish_failed_completion(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    pending: &PendingRun,
    text: String,
    usage: neha::usage::Usage,
    runs: &RunQueue,
) -> Result<Finished, BotError> {
    // The Run ends before its recorder rebuilt the live flag; the record is the
    // one source that cannot launder a tainted Run.
    let tainted = super::auto_review::run_tainted(store, state, pending.run).await;
    match Box::pin(finish_completion(
        store,
        state,
        pending,
        RunOutcome::Reply {
            text,
            usage,
            succeeded: false,
        },
        runs,
        Some(tainted),
    ))
    .await?
    {
        Finished::SteersPending => Err(BotError::internal(
            "a failed run deferred its end for a steer",
        )),
        finished => Ok(finished),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_run<R: RunActionRuntime>(
    execution: RunExecution<'_, R>,
) -> Result<Finished, BotError> {
    let RunExecution {
        store,
        state,
        model,
        events,
        blobs,
        pending,
        mut history,
        mut continuation,
        mut resume,
        mut base_usage,
        recovery,
        offered,
        runs,
        mut log,
        reasoning_redactor,
        runtime,
        planner,
        provider_protocol,
        meter,
    } = execution;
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
                                    events,
                                    log.fanout(),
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
                                    events,
                                    log.fanout(),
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
                        let pictures = replay_pictures(blobs, &current).await;
                        match planner
                            .prepare_recovery(store, state, &current, &offered.mcp, &pictures)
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
                                load_resume_continuation(store, pending.run, &mut replay_resume)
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
                                    events,
                                    log.fanout(),
                                    &current,
                                    text,
                                    succeeded,
                                    usage,
                                    record_step,
                                    reply_usage,
                                    runs,
                                )
                                .await?
                                {
                                    Finished::SteersPending => {
                                        let Some(next) = steered_continuation(
                                            store,
                                            state,
                                            blobs,
                                            &pending,
                                            &offered.mcp,
                                            planner,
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
                        )
                        .await;
                    }
                }
            }
        }
    }
    log.history_cursors = history_cursors;
    let protocol = provider_protocol(&pending.provider)?;
    let provider_id = pending.provider.id.to_string();
    let cache_key = cache_key_for_run(state, pending.run);
    let budget = || {
        // The Pod is handing this Run to a new owner: no Provider attempt
        // starts or retries here. The loop reports the refusal as a clean
        // drain stop, so this guard never ends the Run.
        if log.pod_draining() {
            return Err("the Pod is draining".to_owned());
        }
        // Hosted Compute draining refuses Computer tools, not the Model. A
        // textual step keeps its run alive; the next tool answers the refusal.
        match log.budget_exceeded() {
            Some(budget) => Err(budget.message()),
            None if log.is_closed() => Err("the Space is closed".to_owned()),
            None => Ok(()),
        }
    };
    let mut space_model = SpaceModel::new(
        model,
        &pending.provider.base_url,
        &pending.api_key,
        &pending.model.name,
        &provider_id,
        protocol,
        pending.model.thinking.clone(),
    )
    .with_provider_scope(pending.provider.scope)
    .with_reads_images(pending.model.reads_images)
    .with_budget_guard(&budget)
    .with_cache_key(cache_key.clone());
    let mut compactor = Compactor::new(model, &pending, provider_protocol(&pending.provider)?)
        .with_budget_guard(&budget)
        .with_cache_key(cache_key);
    let review_meter = meter.clone();
    if let Some(meter) = meter {
        let compaction_meter: Arc<dyn crate::billing::UsageMeter> = meter.for_compaction();
        let step_meter: Arc<dyn crate::billing::UsageMeter> = meter;
        space_model = space_model.with_usage_meter(step_meter);
        compactor = compactor.with_usage_meter(compaction_meter);
    }
    // A resumed Run rebuilds its taint from the record, so a restart cannot
    // launder a Run that already read untrusted text.
    let tainted = super::auto_review::run_tainted(store, state, pending.run).await;
    let mut recorder = RunRecorder {
        log: log.clone(),
        model_name: pending.model.name.clone(),
        thinking_level: pending.thinking,
        reasoning_redactor: Some(reasoning_redactor),
        call_index: CallIndex::default(),
        mcp: offered.mcp.clone(),
        identities: HashMap::new(),
        pending_takeover: None,
        recorded_takeover_wait: false,
        compactor,
        trusted_mcp: TrustedMcp::default(),
        meter: review_meter,
        tainted,
        instruction: InstructionState::default(),
    };
    let tools = offered.tools;
    let mcp = &offered.mcp;
    // A run that resumes after a User held its screen observes the screen
    // before it acts: the coordinates of the reply it stood in changed while
    // the User held the keyboard and mouse.
    let observe_before_input = state
        .read()
        .is_ok_and(|state| state.is_handoff_resume(pending.run));
    let allow_silent = pending.allow_silent;
    // A successful answer that raced a steer does not end the Run: the answer
    // is already a recorded step, so the next step replays it and reads the
    // Message. The loop repeats until a finish writes the Run's end or the
    // Run stops waiting.
    loop {
        // A continuation after a steer replans from the Run's original offer,
        // so it re-adds the schemas the Run already loaded. Appending them in
        // recorded order keeps the tool prefix stable across the restart.
        let mut request_tools = tools.clone();
        restore_loaded_tools(state, pending.run, mcp, &mut request_tools);
        // The instruction was frozen when the Run started; the steps of one
        // Run share it byte for byte until a compaction replaces it.
        let mut request = RunRequest::new(
            recorder.start_instruction(),
            std::mem::take(&mut history),
            pending.model.max_output,
        )
        .with_context_window(pending.model.context_limit)
        .with_tools(request_tools)
        .with_thinking(pending.thinking)
        .with_observe_before_input(observe_before_input)
        .with_allow_silent(allow_silent)
        // A Thread may already have a visible answer from a tool.
        .with_allow_empty(pending.chat.is_threaded())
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
        let outcome = match Box::pin(neha_loop::run(
            &runtime,
            &space_model,
            &mut recorder,
            request,
        ))
        .await
        {
            Ok(RunOutcome::Waiting { .. }) => {
                // The approval request is the record's bookmark; the run
                // finishes after the acting User answers.
                runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
                return Ok(Finished::Waiting);
            }
            // The stop command already recorded the end; the loop wrote
            // nothing after it.
            Ok(RunOutcome::Cancelled) => {
                runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
                return Ok(Finished::Cancelled);
            }
            // The Pod is draining: the Model attempt or Action that already
            // ran stays in the record, nothing else starts, and the Run keeps
            // Running for its new owner instead of failing here.
            Ok(RunOutcome::Draining) => {
                runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
                return Ok(Finished::Draining);
            }
            Ok(RunOutcome::StandingAside { reason, skipped }) => {
                // The run's step is recorded as far as it got: the action it
                // stood before has no record, so the resume meets it as new
                // work. A takeover request's wait was committed with the
                // served result; a wait for control names no request and is
                // recorded here, with the calls the step already skipped, so
                // the resume reads them at their call positions.
                if !recorder.recorded_takeover_wait {
                    record_standing_aside(
                        store,
                        state,
                        events,
                        log.fanout(),
                        &pending,
                        &reason,
                        &skipped,
                    )
                    .await?;
                }
                runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
                return Ok(Finished::Waiting);
            }
            Ok(RunOutcome::Reply {
                text,
                usage,
                succeeded,
            }) => RunOutcome::Reply {
                text,
                usage: usage + base_usage,
                succeeded,
            },
            // An append the stop overtook reports the same thing as the
            // check.
            Err(LoopError::Cancelled) => {
                runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
                return Ok(Finished::Cancelled);
            }
            // An approval path (Auto review or a first-use claim) saw the Pod
            // draining before the Action started: nothing was recorded, and
            // the Run stays resumable for its new owner.
            Err(LoopError::Draining) => {
                runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
                return Ok(Finished::Draining);
            }
            Err(error) => RunOutcome::Reply {
                text: format!("I could not finish the run: {error}"),
                usage: known_usage(state, pending.run),
                succeeded: false,
            },
        };
        match Box::pin(finish_completion(
            store,
            state,
            &pending,
            outcome,
            runs,
            Some(recorder.tainted),
        ))
        .await?
        {
            Finished::SteersPending => {
                // The reply is a completed step now; rebuild the next request
                // from the record, which replays the answer and leaves the
                // steer for this step's boundary. The Run keeps the Bot's
                // execution place while this continuation works, so a second
                // Message sent during it steers the same Run.
                let Some(next) =
                    steered_continuation(store, state, blobs, &pending, &offered.mcp, planner)
                        .await?
                else {
                    return Ok(Finished::Cancelled);
                };
                recorder.pending_takeover = None;
                recorder.recorded_takeover_wait = false;
                history = next.history;
                recorder.log.history_cursors = next.history_cursors;
                continuation = None;
                resume = next.resume;
                start_step = Some(next.start_step);
                base_usage = next.base_usage;
            }
            finished => return Ok(finished),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use neha::id::Id;
    use serde_json::json;

    use super::PendingRun;
    use super::settle_completion;
    use crate::state::{RunView, SharedRuntime, SharedState, State};

    fn run_view(run: Id) -> RunView {
        let mut view: RunView = serde_json::from_value(json!({
            "id": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": crate::state::RunStatus::Running,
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
        let shared = SharedState::from_state(state);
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
        let shared = SharedState::from_state(state);
        let error = settle_completion(&shared, run, true, String::new(), true)
            .expect_err("a run that acted cannot end silently on nothing");
        assert!(
            error.to_string().contains("empty reply"),
            "the refusal names the empty answer: {error}"
        );
    }

    #[test]
    fn an_empty_reply_on_a_silent_run_with_nothing_visible_stays_silent() {
        let run = Id::new();
        let mut state = State::default();
        state.runs.insert(run, run_view(run));
        let shared = SharedState::from_state(state);
        assert_eq!(
            settle_completion(&shared, run, true, String::new(), true).unwrap(),
            (String::new(), true)
        );
    }

    #[test]
    fn a_resumed_run_with_a_recorded_space_call_gets_the_space_schemas() {
        use neha::record::{RecordedCall, RunReply};

        let run = Id::new();
        let reply = |tool: &str, server: Option<Id>| RunReply {
            run,
            step: 1,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![RecordedCall {
                call: "call-0".to_owned(),
                tool: tool.to_owned(),
                server,
                model_name: None,
                arguments: json!({}),
                refused: None,
            }],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),
        };
        let mut state = State::default();
        state
            .replies
            .insert(run, vec![reply(neha_loop::tools::SPACE_INFO, None)]);
        let shared = SharedState::from_state(state);

        let mut tools = Vec::new();
        super::append_recorded_space_management(&shared, Some(run), true, &mut tools);
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [neha_loop::tools::SPACE_INFO],
            "a legacy recorded Space call brings only its schema back once"
        );
        // A second pass appends nothing.
        super::append_recorded_space_management(&shared, Some(run), true, &mut tools);
        assert_eq!(tools.len(), 1);

        // Authority and the Subagent lane still decide.
        let mut unauthorized = Vec::new();
        super::append_recorded_space_management(&shared, Some(run), false, &mut unauthorized);
        assert!(unauthorized.is_empty());
        let mut subagent = Vec::new();
        super::append_recorded_space_management(&shared, Some(run), false, &mut subagent);
        assert!(subagent.is_empty());

        // A server's tool with a built-in name is not the Space's own call.
        let mut other = State::default();
        other.replies.insert(
            run,
            vec![reply(neha_loop::tools::SPACE_INFO, Some(Id::new()))],
        );
        let other = SharedState::from_state(other);
        let mut tools = Vec::new();
        super::append_recorded_space_management(&other, Some(run), true, &mut tools);
        assert!(tools.is_empty());
    }

    #[test]
    fn a_refused_call_never_restores_a_space_management_schema() {
        use neha::record::{RecordedCall, RunReply};

        let run = Id::new();
        let reply = |calls: Vec<(&str, Option<&str>)>| RunReply {
            run,
            step: 1,
            consumed_steers: Vec::new(),
            content: None,
            calls: calls
                .into_iter()
                .enumerate()
                .map(|(index, (tool, refused))| RecordedCall {
                    call: format!("call-{index}"),
                    tool: tool.to_owned(),
                    server: None,
                    model_name: None,
                    arguments: json!({}),
                    refused: refused.map(str::to_owned),
                })
                .collect(),
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),
        };
        let restore = |replies: Vec<RunReply>| {
            let mut state = State::default();
            state.replies.insert(run, replies);
            let shared = SharedState::from_state(state);
            let mut tools = Vec::new();
            super::append_recorded_space_management(&shared, Some(run), true, &mut tools);
            tools.into_iter().map(|tool| tool.name).collect::<Vec<_>>()
        };

        // A hallucinated Space call the loop refused never ran, so resuming
        // the Run must not resurrect its schema.
        assert!(
            restore(vec![reply(vec![(
                neha_loop::tools::SPACE_MOVE_BOT,
                Some("the tool is not offered"),
            )])])
            .is_empty()
        );

        // A refused loader loaded nothing either: an accepted legacy Space
        // call keeps its schema instead of being hidden behind load_tools
        // history it never created.
        assert_eq!(
            restore(vec![
                reply(vec![(
                    neha_loop::tools::LOAD_TOOLS,
                    Some("the tool is not offered"),
                )]),
                reply(vec![(neha_loop::tools::SPACE_INFO, None)]),
            ]),
            [neha_loop::tools::SPACE_INFO]
        );
    }

    #[test]
    fn a_resumed_run_with_load_tools_history_keeps_its_loaded_subset() {
        use neha::record::{RecordedCall, RunReply};

        use crate::bot::run::journal::McpCatalog;

        let run = Id::new();
        let reply = |step: u32, call: &str, tool: &str| RunReply {
            run,
            step,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![RecordedCall {
                call: call.to_owned(),
                tool: tool.to_owned(),
                server: None,
                model_name: None,
                arguments: json!({}),
                refused: None,
            }],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),
        };
        let mut state = State::default();
        state.replies.insert(
            run,
            vec![
                reply(1, "load-0", neha_loop::tools::LOAD_TOOLS),
                reply(2, "call-0", neha_loop::tools::SPACE_INFO),
            ],
        );
        state.memory_answers.insert(
            (run, 1, "load-0".to_owned()),
            json!({"loaded": [neha_loop::tools::SPACE_MOVE_BOT, neha_loop::tools::SPACE_INFO]})
                .to_string(),
        );
        let shared = SharedState::from_state(state);
        let mut tools = Vec::new();
        super::append_recorded_space_management(&shared, Some(run), true, &mut tools);
        assert!(
            tools.is_empty(),
            "a current Run does not get the legacy direct offer beside its loader"
        );
        let catalog = McpCatalog::default().with_neha_group();
        super::restore_loaded_tools(&shared, run, &catalog, &mut tools);
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [
                neha_loop::tools::SPACE_MOVE_BOT,
                neha_loop::tools::SPACE_INFO
            ],
            "only the loaded Space tools are restored, in the order they were loaded"
        );
    }

    #[test]
    fn a_subagent_never_receives_the_neha_group() {
        let owner = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let mut state = State::default();
        let view: crate::state::BotView = serde_json::from_value(json!({
            "id": bot,
            "owner": owner,
            "name": "Neha",
            "computer": Id::new(),
            "chat": Id::new(),
        }))
        .unwrap();
        state.bots.insert(bot, view);
        state.primary_bots.insert(owner, bot);
        let mut parent = run_view(run);
        parent.bot = bot;
        parent.acting = owner;
        state.runs.insert(run, parent);

        let shared = SharedState::from_state(state.clone());
        assert!(
            super::run_may_manage_space(&shared, bot, owner, Some(run)),
            "the Primary Bot's parent Run manages the Space"
        );
        assert!(
            super::run_may_manage_space(&shared, bot, owner, None),
            "a Bot-level check with no Run reads only the authority"
        );
        assert!(
            !super::run_may_manage_space(&shared, bot, Id::new(), Some(run)),
            "another acting User never manages this Space"
        );

        state.runs.get_mut(&run).unwrap().subagent = Some(Id::new());
        let subagent = SharedState::from_state(state);
        assert!(
            !super::run_may_manage_space(&subagent, bot, owner, Some(run)),
            "a Subagent never gets the group under a Primary Bot parent"
        );
    }

    #[test]
    fn restored_loaded_tools_read_only_the_runs_own_load_answers() {
        use neha::record::{RecordedCall, RunReply};

        use crate::bot::run::journal::{ExposedMcpTool, McpCatalog};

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
                // A recorded legacy loader call restores the same schemas.
                reply(
                    child,
                    1,
                    "load-child",
                    neha_loop::tools::LEGACY_LOAD_MCP_TOOLS,
                ),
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
                })
                .collect(),
        )
        .with_neha_group();
        let shared = SharedState::from_state(state);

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
            "a legacy loader answer rebuilds its child schemas and not a Memory answer"
        );
    }

    /// The one Run request an environment test reads.
    fn pending_run(bot: &crate::state::BotView, run: &RunView, computer: Id) -> PendingRun {
        use crate::state::{ChatStatus, ChatView, ConversationView};

        let chat = ChatView {
            id: bot.chat,
            owner: bot.owner,
            bot: bot.id,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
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
            run: run.id,
            chat: ConversationView::Chat(chat),
            bot: bot.clone(),
            computer,
            acting: bot.owner,
            message: run.message,
            command: run.command,
            settles_command: true,
            allow_silent: false,
            origin: neha::record::RunOrigin::User,
            quiet: false,
            standing_command: None,
            cwd: None,
            cwd_configured: false,
            access: Default::default(),
            once_grant: None,
            once_read_grant: None,
            model,
            provider,
            api_key: String::new(),
            thinking: None,
        }
    }

    #[tokio::test]
    async fn an_ssh_home_run_receives_no_environment() {
        let owner = Id::new();
        let computer = Id::new();
        let mut bot = crate::commands::fixtures::bot_view();
        bot.owner = owner;
        bot.computer = computer;
        let mut run = crate::commands::fixtures::run_view(None);
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(computer);
        let mut state = State::default();
        state.bots.insert(bot.id, bot.clone());
        state.runs.insert(run.id, run.clone());
        state.computers.insert(
            computer,
            crate::entities::recorded_computer(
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
                None,
            )
            .unwrap(),
        );
        let shared = SharedState::from_state(state);
        let runtime = SharedRuntime::default();
        runtime.lock().expect("the runtime state").url = Some("http://127.0.0.1:1".to_owned());
        let pending = pending_run(&bot, &run, computer);

        let environment = super::bot_environment(
            &shared,
            &runtime,
            &pending,
            false,
            &crate::computer_link::ComputerLinks::default(),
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

    #[tokio::test]
    async fn a_stale_ssh_runtime_refuses_and_a_managed_one_never_goes_stale() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let secrets = std::sync::Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
        let pool = crate::ssh::SshPool::new(secrets, crate::ssh::SshEgress::private_for_test());
        let computer = Id::new();
        let ssh = super::RunRuntime::Ssh(crate::ssh::SshRuntime::new(
            std::sync::Arc::clone(&pool),
            crate::ssh::SshTarget {
                computer,
                config: neha::record::SshComputerConfig {
                    host: "127.0.0.1".to_owned(),
                    port: 2222,
                    username: "tester".to_owned(),
                    host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                        .to_owned(),
                    auth_kind: neha::record::SshAuthKind::Password,
                    read_only: false,
                },
                workspace: String::new(),
            },
            pool.generation(computer),
            Duration::from_secs(1),
            neha_computer::picture::encode_image,
        ));
        assert!(
            ssh.stale_reason().is_none(),
            "a runtime that just took its snapshot is not stale"
        );

        // The owner's change moves the Computer to a new generation: the
        // snapshot no longer describes the host the action would reach.
        pool.evict(computer);
        assert_eq!(
            ssh.stale_reason().as_deref(),
            Some(crate::ssh::CHANGED_AFTER_START),
            "a stale snapshot names the change in the pool's words"
        );

        let managed =
            super::RunRuntime::Managed(neha_computer::LocalRuntime::new(directory.path()).unwrap());
        assert!(
            managed.stale_reason().is_none(),
            "a Computer inside this process has no settings snapshot to outlive"
        );
    }
}
