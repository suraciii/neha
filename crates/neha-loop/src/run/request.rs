//! Builds and sends one Model request, including projection and retry.

use neha::id::Id;
use neha::surface::ThinkingLevel;
use neha::usage::Usage;

use crate::model::{
    Continuation, Message, Model, ModelFailure, ModelRequest, NativeWebSearchSpec, RunFailureCode,
    ToolSpec,
};

use super::calls::{model_calls, step_calls};
use super::projection::{
    Anchor, Fingerprint, Projection, context_threshold, fingerprinted, may_compact,
    project_for_model, projection_chars_and_picture_bytes, prompt_tokens, retain_tokens,
    slim_for_overflow, wire_max_output, with_system,
};
use super::resume::PreparedStep;
use super::{
    CompactionMode, FAILURE_STREAK_BREAKER, FAILURE_STREAK_THRESHOLD, FailureKind,
    FailureSignature, LoopError, REPEAT_STREAK_THRESHOLD, Recorder, RepeatKey, RepeatStreak,
    RunOutcome, Runtime,
};

/// The maximum automatic retries inside one Run when a reply is cut off at the
/// single-response output limit before completing a tool call or producing text.
const MAX_TRUNCATED_RETRIES: u8 = 2;

/// The inputs one fresh Model request uses.
pub(super) struct RequestConfig<'a> {
    pub(super) step: u32,
    pub(super) tools: &'a [ToolSpec],
    pub(super) max_output: u32,
    pub(super) max_output_stated: bool,
    pub(super) context_window: u32,
    pub(super) thinking: Option<ThinkingLevel>,
    pub(super) allow_empty: bool,
    pub(super) allow_silent: bool,
    pub(super) reads_images: bool,
    /// A one-shot factual hint about a repeated tool failure; it rides only
    /// this request's projection.
    pub(super) failure_hint: Option<String>,
    /// Keep the tool declarations attached for wire compatibility and cache
    /// reuse, but tell the Provider not to invoke any tool on this turn.
    pub(super) disable_tools: bool,
    /// The vendor-native web tools this step enables, when the Space's web
    /// routing chose native search.
    pub(super) native_web_search: Option<NativeWebSearchSpec>,
}

/// The run state one fresh Model request advances.
pub(super) struct RequestState<'a> {
    pub(super) messages: &'a mut Vec<Message>,
    pub(super) usage: &'a mut Usage,
    pub(super) anchor: &'a mut Option<Anchor>,
    /// Whether this Run already tried the proactive pressure compaction.
    pub(super) compacted: &'a mut bool,
    /// Whether this Run already tried the passive `ContextTooLong` recovery.
    pub(super) overflow_compacted: &'a mut bool,
    /// How many automatic output-truncation recovery retries this Run has spent.
    pub(super) truncation_retries: &'a mut u8,
    pub(super) continuation: &'a mut Option<Continuation>,
    /// The Run's repeated-success streak, cleared when a Steer changes what
    /// the Model should do next: what it was repeating is no longer the answer
    /// the Run owes, so the reminder starts over under the new direction.
    pub(super) repeat: &'a mut RepeatStreak,
}

/// A request either finishes the run or prepares the step dispatch executes.
pub(super) enum RequestStep {
    Finished(RunOutcome),
    Ready(PreparedStep),
}

/// Runs one fresh Model request and records its reply before dispatch starts.
pub(super) async fn request_step<R, M, Rec>(
    runtime: &R,
    model: &M,
    recorder: &mut Rec,
    config: RequestConfig<'_>,
    state: RequestState<'_>,
) -> Result<RequestStep, LoopError>
where
    R: Runtime + Sync,
    M: Model + Sync,
    Rec: Recorder + Send,
{
    let RequestConfig {
        step,
        tools,
        max_output,
        max_output_stated,
        context_window,
        thinking,
        allow_empty,
        allow_silent,
        reads_images,
        failure_hint,
        disable_tools,
        native_web_search,
    } = config;
    let RequestState {
        messages,
        usage,
        anchor,
        compacted,
        overflow_compacted,
        truncation_retries,
        continuation,
        repeat,
    } = state;

    // A Message that steered this Run joins the request at its step boundary,
    // after the results of the step before it. Its pictures share the trigger's
    // turn budget. The reply records the Messages it read, so a steer that lands
    // after this request stays for the next step.
    let mut steers = recorder.steers_for_request(messages, reads_images).await?;
    if !reads_images {
        for steer in &mut steers {
            steer.pictures.clear();
        }
    }
    let mut consumed_steers = Vec::with_capacity(steers.len());
    for steer in &mut steers {
        consumed_steers.push(steer.message);
        messages.push(
            Message::user(steer.text.clone()).with_pictures(std::mem::take(&mut steer.pictures)),
        );
    }
    if !consumed_steers.is_empty() {
        // A Steer is a new instruction from the acting User: the Run's
        // direction changed, so an earlier idle loop is history rather than
        // the state the Model is still in. A hint the last step queued goes
        // with it, because this request would otherwise remind the Model
        // about work the User just replaced. A tripped breaker is not cleared
        // this way: it is how the Run ends, and the last reply still owes the
        // User the reason it stopped.
        if !repeat.is_tripped() {
            repeat.clear();
        }
    }
    // Taken after the Steer check above, which cleared the streak: a Steer that
    // arrived for this very request replaced what the Run was doing, so a
    // reminder about the work it replaced must not ride along. Read here rather
    // than held in the config because the overflow and truncation retries
    // rebuild the projection and must carry it.
    let repeat_hint = repeat.take_hint();
    // One request carries at most one hint per rule. Different rules can both
    // be pending — a step may fail one call three times and then succeed
    // another three times — and both facts stay true, so they ride one turn
    // rather than one replacing the other.
    let failure_hint = match (failure_hint, repeat_hint) {
        (Some(failure), Some(repeat)) => Some(format!("{failure}\n\n{repeat}")),
        (failure, repeat) => failure.or(repeat),
    };
    // A finished Subagent is data for the parent Bot, not a Message in the
    // Chat: it joins the request as a User turn and the reply records which
    // Subagent Runs it read.
    let deliveries = recorder.deliveries().await?;
    for delivery in &deliveries {
        messages.push(Message::user(delivery.text.clone()));
    }
    let consumed_deliveries: Vec<Id> = deliveries
        .into_iter()
        .map(|delivery| delivery.run)
        .collect();
    // The instruction was frozen when the Run started; only a compaction,
    // which cut the history it described, replaces it.
    if let Some(system) = recorder.instruction().await? {
        messages[0] = Message::system(system);
    }
    // The request is a projection: at its pressure point, old tool results are
    // pruned without a Model call first, and only a projection that still
    // reaches the threshold is compacted once. The loop's own Messages keep the
    // original text; only the copy sent to the Model is trimmed.
    let mut projection = project_for_model(
        messages,
        tools,
        anchor.as_ref(),
        context_window,
        max_output,
        reads_images,
    );
    // Whether the projection `project_for_request` built still derives from
    // the anchored prefix. A compaction drops the anchor, so a retry that
    // rebuilds the sent Messages counts them from zero like the loop did.
    let mut rebuild_with_anchor = true;
    if !*compacted
        && context_threshold(context_window, max_output)
            .is_some_and(|threshold| projection.estimate >= threshold)
        && let Some(compaction) = recorder
            .compact(
                step,
                messages,
                tools,
                CompactionMode::Pressure,
                retain_tokens(context_window, max_output).unwrap_or(0),
            )
            .await?
    {
        *compacted = true;
        *messages = with_system(messages, compaction);
        projection = project_for_model(
            messages,
            tools,
            None,
            context_window,
            max_output,
            reads_images,
        );
        rebuild_with_anchor = false;
    }
    // A one-shot sentence a resumed Run owes this request rides the projection
    // only: it is not a Message of the history, and the next request does not
    // read it again.
    let note = recorder.one_shot_note().await?;
    if let Some(note) = note.as_deref() {
        projection.messages.push(Message::user(note));
    }
    // A repeated tool failure the last step observed rides this projection
    // only, like the one-shot note, and merges onto a trailing User turn so
    // strict role-alternation Providers never see consecutive user messages.
    if let Some(hint) = failure_hint.as_deref() {
        projection.messages = with_user_hint(projection.messages, hint);
    }
    // The step's setup waited on the record: a stop that landed while it did
    // must not reach the Provider.
    if recorder.cancelled().await {
        return Ok(RequestStep::Finished(RunOutcome::Cancelled));
    }
    // The reply this request produces is bound to the observation the run holds
    // now, before any of its actions runs.
    runtime.begin_decision();
    // Keep the unretried projection so a second truncation retry replaces its
    // own hint instead of duplicating hints or stacking consecutive User turns.
    let mut truncation_base: Option<Vec<Message>> = None;
    // A final reply that chose silence is asked once, and only once, whether it
    // meant to swallow work the User is waiting on. A Model that answers
    // `NO_REPLY` again after being told not to is taken at its word.
    let mut silent_nudged = false;
    let reply = loop {
        // Compaction and a context-too-large retry can both wait on the record.
        // Recheck immediately before every request, including the retried one,
        // rather than only at step top.
        if recorder.draining().await {
            return Ok(RequestStep::Finished(RunOutcome::Draining));
        }
        if let Some(outcome) = budget_outcome(recorder, *usage).await {
            return Ok(RequestStep::Finished(outcome));
        }
        // The reply limit stays inside the room the projection leaves: a
        // Model declared with an output limit as large as its window would
        // otherwise be refused for `prompt + max_tokens > window` on every
        // step, and the retry below reads the compaction's shorter projection.
        // When `max_output` was not stated by any authoritative source, leave
        // the wire limit unset so optional-cap protocols use the Model's own
        // native ceiling instead of truncating at a guessed fallback.
        let wire_output = max_output_stated
            .then(|| wire_max_output(context_window, max_output, projection.estimate));
        // The request owns the projection's Messages. Fingerprint the prefix
        // the Provider will count before handing them over, so the anchor
        // still names exactly what was sent without cloning the history.
        let sent_prefix: Vec<Fingerprint> = projection.messages.iter().map(fingerprinted).collect();
        // What this request costs, measured before the projection hands its
        // Messages to the Provider: a `context_too_large` retry is accepted only
        // when it is smaller than this, and pictures are bytes rather than
        // characters, so both figures are taken in one place.
        let (sent_chars, sent_pic_bytes) = projection_chars_and_picture_bytes(&projection);
        // Whether the request carried a Provider-native continuation: dropping
        // one is a third way a retry sheds input, even when the text and the
        // pictures stay the same size.
        let sent_has_continuation = continuation.is_some();
        let sent_messages = std::mem::take(&mut projection.messages);
        match model
            .complete(ModelRequest {
                messages: sent_messages,
                tools: tools.to_vec(),
                max_output: wire_output,
                thinking,
                continuation: continuation.clone(),
                allow_empty: !silent_nudged && (allow_empty || runtime.may_finish_silently()),
                disable_tools,
                native_web_search,
            })
            .await
        {
            Ok(reply) => {
                // A Run that was admitted for a silent answer can end with
                // `NO_REPLY`, but not when its last reply was a Subagent's
                // finished work: that would swallow a result the User is
                // waiting on. The Space decides whether this is that shape and
                // hands back one sentence; the retry carries the sentence
                // beside the same deliveries, so the Model answers with the
                // outcome instead of staying silent.
                if reply.tool_calls.is_empty()
                    && allow_silent
                    && !silent_nudged
                    && matches!(
                        crate::silent::classify_final_reply(
                            reply.content.as_deref().unwrap_or(""),
                            true
                        ),
                        crate::silent::FinalReply::Silent
                    )
                    && let Some(nudge) = recorder.silent_reply_nudge(&consumed_deliveries).await
                {
                    silent_nudged = true;
                    // The silent reply was paid for, so its usage stays even
                    // though the reply itself is not recorded: the retry's
                    // usage is added on top when it answers.
                    *usage += reply.usage;
                    let base = {
                        let anchor = if rebuild_with_anchor {
                            anchor.as_ref()
                        } else {
                            None
                        };
                        let mut rebuilt = project_for_model(
                            messages,
                            tools,
                            anchor,
                            context_window,
                            max_output,
                            reads_images,
                        );
                        if let Some(note) = note.as_deref() {
                            rebuilt.messages.push(Message::user(note));
                        }
                        if let Some(hint) = failure_hint.as_deref() {
                            rebuilt.messages = with_user_hint(rebuilt.messages, hint);
                        }
                        rebuilt.messages
                    };
                    projection.replace_messages(with_user_hint(base, &nudge), tools);
                    continue;
                }
                break (reply, sent_prefix);
            }
            Err(failure) => {
                // A drain that landed during the failed attempt (or stopped
                // its retry) leaves the Run Running for its new owner: the
                // failure this Pod saw is not the Run's end.
                if recorder.draining().await {
                    return Ok(RequestStep::Finished(RunOutcome::Draining));
                }
                // A stop that aborted the in-flight attempt (or its retry)
                // ends the Run without reporting the interruption as a reply.
                if recorder.cancelled().await {
                    return Ok(RequestStep::Finished(RunOutcome::Cancelled));
                }
                if failure.budget_exceeded {
                    return Ok(RequestStep::Finished(RunOutcome::Reply {
                        text: failure.detail.clone(),
                        usage: *usage + failure.usage,
                        succeeded: false,
                        error_code: failure.error_code,
                        error: Some(failure.detail),
                    }));
                }
                // A Provider that reports the input as too long gets its own
                // compaction slot, with no retained tail and one retry, and
                // only a projection strictly shorter than the refused one is
                // retried: the same text would be refused again. The pressure
                // slot never blocks this recovery.
                if failure.context_too_large
                    && !*overflow_compacted
                    && may_compact(context_window, max_output)
                {
                    // The slot is spent before the compaction is attempted: a
                    // Run gets one passive recovery, and a compaction that
                    // produced nothing, or a retry the Provider refuses again,
                    // must not send the loop back through this branch.
                    *overflow_compacted = true;
                    let compaction = recorder
                        .compact(step, messages, tools, CompactionMode::Overflow, 0)
                        .await?;
                    if let Some(compaction) = compaction {
                        *messages = with_system(messages, compaction);
                    }
                    let mut candidate = project_for_model(
                        messages,
                        tools,
                        None,
                        context_window,
                        max_output,
                        reads_images,
                    );
                    if let Some(note) = note.as_deref() {
                        candidate.messages.push(Message::user(note));
                    }
                    if let Some(hint) = failure_hint.as_deref() {
                        candidate.messages = with_user_hint(candidate.messages, hint);
                    }
                    if shrink_overflow_candidate(
                        &mut candidate,
                        tools,
                        (sent_chars, sent_pic_bytes),
                        sent_has_continuation,
                    ) {
                        // The anchor names the count of the request that was
                        // refused, so it must not outlive it: the retry's
                        // estimate starts over from the slim candidate.
                        *continuation = None;
                        *anchor = None;
                        truncation_base = None;
                        rebuild_with_anchor = false;
                        projection = candidate;
                        continue;
                    }
                }
                // A truncated tool call (or empty truncated reply, e.g. from
                // thinking hitting max_output) executed nothing and leaves no
                // usable answer. Give the Model up to two in-run retries with
                // a factual hint so it can split large scripts or files into
                // smaller steps. Keep `continuation` intact so a tool round's
                // signed thinking blocks survive the retry, and merge onto a
                // trailing User turn so strict role-alternation Providers never
                // see consecutive `user` messages.
                if failure.error_code == Some(RunFailureCode::Truncated)
                    && (failure.truncated_tool_call || failure.partial_text.is_none())
                    && *truncation_retries < MAX_TRUNCATED_RETRIES
                {
                    *truncation_retries += 1;
                    *usage += failure.usage;
                    let base = truncation_base
                        .get_or_insert_with(|| {
                            let anchor = if rebuild_with_anchor {
                                anchor.as_ref()
                            } else {
                                None
                            };
                            let mut rebuilt = project_for_model(
                                messages,
                                tools,
                                anchor,
                                context_window,
                                max_output,
                                reads_images,
                            );
                            if let Some(note) = note.as_deref() {
                                rebuilt.messages.push(Message::user(note));
                            }
                            if let Some(hint) = failure_hint.as_deref() {
                                rebuilt.messages = with_user_hint(rebuilt.messages, hint);
                            }
                            rebuilt.messages
                        })
                        .clone();
                    let hint =
                        truncation_retry_hint(wire_output, if disable_tools { &[] } else { tools });
                    projection.replace_messages(with_user_hint(base, &hint), tools);
                    continue;
                }
                return Ok(RequestStep::Finished(failure_outcome(&failure, *usage)));
            }
        }
    };
    let (reply, sent_prefix) = reply;
    // The anchor names the exact Messages the request sent: a projection that
    // replaced old results with placeholders is fingerprinted as sent, so a
    // later request with the original text is not mistaken for the same prefix.
    *anchor = Some(Anchor {
        tokens: prompt_tokens(reply.usage),
        prefix: sent_prefix,
        pruned_state: projection.pruned,
    });
    *usage += reply.usage;
    if reply.tool_calls.is_empty() {
        // A step with no actions completes when the Model answers, but its reply
        // still belongs in the record.
        recorder
            .reply(
                step,
                reply.content.clone(),
                reply.reasoning,
                Vec::new(),
                reply.usage,
                consumed_steers.clone(),
                consumed_deliveries.clone(),
                reply.continuation.clone(),
                reply.web_activities.clone(),
            )
            .await?;
        recorder
            .step(step, reply.usage, 0, Vec::new(), reply.web_activities)
            .await?;
        let may_end_silently =
            runtime.may_finish_silently() || allow_silent && recorder.may_end_silently().await;
        return Ok(RequestStep::Finished(final_reply(
            reply.content,
            *usage,
            may_end_silently,
        )));
    }
    let calls = step_calls(step, &reply.tool_calls, tools)?;
    // The assistant turn the Model sees must answer under the same tool-call
    // identifiers the record keeps. A provider may send a blank identifier; the
    // stable fallback replaces it, and a provider-native continuation that still
    // holds the raw id cannot pair with the normalized turn, so it is dropped.
    let normalized = calls
        .iter()
        .zip(&reply.tool_calls)
        .any(|(call, original)| call.recorded.call != original.id);
    let reply_continuation = if normalized { None } else { reply.continuation };
    recorder
        .reply(
            step,
            reply.content.clone(),
            reply.reasoning,
            calls.iter().map(|call| call.recorded.clone()).collect(),
            reply.usage,
            consumed_steers,
            consumed_deliveries,
            reply_continuation.clone(),
            reply.web_activities.clone(),
        )
        .await?;
    messages.push(
        Message::assistant_with_calls(reply.content, model_calls(&calls))
            .with_continuation(reply_continuation.clone()),
    );
    *continuation = reply_continuation;
    Ok(RequestStep::Ready(PreparedStep {
        calls,
        reply_usage: reply.usage,
        from: 0,
        approved: None,
        all_done: false,
        handoff: false,
        resumed_skips: Vec::new(),
        replayed_observed: false,
        web_activities: reply.web_activities,
    }))
}

/// Shrinks a projection the Provider just refused as too large, and reports
/// whether the result is worth retrying.
///
/// A recovery has two halves. [`slim_for_overflow`] sheds what the request can
/// obviously lose without a Model call: every picture, every tool result but
/// the newest, and the `plan` result's protection. The judgement then compares
/// the candidate against the request the Provider actually refused, in the
/// three ways a request can shrink - characters, picture bytes, and a dropped
/// Provider-native continuation - because no single figure answers it: a retry
/// that drops megabytes of screenshots without changing a character is cheaper,
/// and a retry whose text grew is not, however few pictures it carries.
fn shrink_overflow_candidate(
    candidate: &mut Projection,
    tools: &[ToolSpec],
    (sent_chars, sent_pic_bytes): (u64, u64),
    sent_has_continuation: bool,
) -> bool {
    slim_for_overflow(candidate, tools);
    let (candidate_chars, candidate_pic_bytes) = projection_chars_and_picture_bytes(candidate);
    // The retry drops the continuation, so it never carries one: that is the
    // third term below, and it only counts when the text and the pictures did
    // not grow.
    let now_has_continuation = false;

    candidate_chars < sent_chars
        || (candidate_pic_bytes < sent_pic_bytes && candidate_chars <= sent_chars)
        || (sent_has_continuation
            && !now_has_continuation
            && candidate_chars <= sent_chars
            && candidate_pic_bytes <= sent_pic_bytes)
}

/// Returns the terminal outcome for an exhausted Run budget, if one is reached.
pub(super) async fn budget_outcome<Rec>(recorder: &mut Rec, usage: Usage) -> Option<RunOutcome>
where
    Rec: Recorder + Send,
{
    let budget = recorder.budget_exceeded().await?;
    Some(RunOutcome::Reply {
        text: budget.message(),
        usage,
        succeeded: false,
        error_code: Some(RunFailureCode::BudgetExceeded),
        error: None,
    })
}

/// The outcome of a final reply.
pub(super) fn final_reply(content: Option<String>, usage: Usage, allow_silent: bool) -> RunOutcome {
    let text = content.unwrap_or_default();
    if text.trim().is_empty() && !allow_silent {
        RunOutcome::Reply {
            text: "The Model returned an empty reply.".to_owned(),
            usage,
            succeeded: false,
            error_code: Some(RunFailureCode::EmptyReply),
            error: None,
        }
    } else {
        RunOutcome::Reply {
            text,
            usage,
            succeeded: true,
            error_code: None,
            error: None,
        }
    }
}

/// Builds the factual recovery hint appended when a reply is cut off before
/// completing its tool call or producing reply text.
fn truncation_retry_hint(wire_output: Option<u32>, tools: &[ToolSpec]) -> String {
    let has_write_file = tools.iter().any(|tool| tool.name == neha::tool::WRITE_FILE);
    let limit = wire_output.map_or_else(String::new, |tokens| format!(" ({tokens} tokens)"));
    if has_write_file {
        format!(
            "Your previous reply was cut off at the single-response output limit{limit} \
             before completing, so nothing from it was executed. Split large files, scripts, \
             or deliverables into smaller steps (for example, write a file in parts with \
             `write_file(..., append: true)`) and continue."
        )
    } else {
        format!(
            "Your previous reply was cut off at the single-response output limit{limit} \
             before completing, so nothing from it was executed. Break the work into smaller \
             steps and continue."
        )
    }
}

/// The longest target text a repeated-failure hint names.
const HINT_TARGET_CHARS: usize = 160;

/// The longest canonical-argument text a repeated-success hint names.
///
/// Longer than a failure target because the identity of a repeated success is
/// its whole argument object, and clipping too early would hide which field
/// changed. Still bounded: a hint rides every request's context.
const HINT_ARGUMENTS_CHARS: usize = 500;

/// Builds the factual hint appended once when the same tool call has failed or
/// timed out [`FAILURE_STREAK_THRESHOLD`] times in a row.
pub(super) fn repeated_failure_hint(signature: &FailureSignature) -> String {
    let (outcome, call) = failure_signature_parts(signature);
    format!(
        "The same tool call has {outcome} {FAILURE_STREAK_THRESHOLD} times in a row: {call}. \
         Stop repeating it: change the approach, split the work into smaller steps, or tell the \
         User what is blocking you and deliver what is already complete."
    )
}

/// Builds the factual hint appended when the repeated-failure circuit breaker
/// trips after [`FAILURE_STREAK_BREAKER`] consecutive failures and disables
/// tools for one final wrap-up reply.
pub(super) fn repeated_failure_breaker_hint(signature: &FailureSignature) -> String {
    let (outcome, call) = failure_signature_parts(signature);
    format!(
        "The same tool call has {outcome} {FAILURE_STREAK_BREAKER} times in a row: {call}. \
         Tool calls are disabled for this final reply. Explain clearly to the User what blocked \
         you and summarize any work already completed."
    )
}

/// Builds the fallback reply when a Model still emits unoffered tool calls on
/// the tool-free circuit-breaker wrap-up turn.
pub(super) fn repeated_failure_stop_reply(signature: &FailureSignature) -> String {
    let (outcome, call) = failure_signature_parts(signature);
    format!(
        "I stopped because the same tool call {outcome} {FAILURE_STREAK_BREAKER} times in a row: \
         {call}."
    )
}

fn failure_signature_parts(signature: &FailureSignature) -> (&'static str, String) {
    let outcome = match signature.kind {
        FailureKind::Failed => "failed",
        FailureKind::TimedOut => "timed out",
    };
    let call = match &signature.target {
        Some(target) => format!(
            "the `{}` tool with `{}`",
            signature.tool,
            clip_hint_target(target, HINT_TARGET_CHARS)
        ),
        None => format!("the `{}` tool", signature.tool),
    };
    (outcome, call)
}

/// The sentence both repeated-success hints end with.
///
/// The hints describe one Key of one Run, and a Model reads them as permission
/// to give up. Naming what they do not mean keeps a reminder about idle
/// repetition from becoming a verdict on the whole task.
pub(super) const REPEAT_GUARDRAILS: &str = "Repetition alone does not establish that the entire task has \
     failed. This is a temporary runtime reminder for this turn only; do not save it to Memory or \
     Skills.";

/// Builds the factual hint appended once when the same call has returned the
/// same result [`REPEAT_STREAK_THRESHOLD`] times in a row.
pub(super) fn repeated_success_hint(key: &RepeatKey) -> String {
    let call = repeat_key_call(key);
    format!(
        "The same tool call has returned the exact same result {REPEAT_STREAK_THRESHOLD} times in \
         a row: {call}. Nothing changed in between, so repeating it again will not make progress. \
         Change the approach or deliver what you already have to the User. {REPEAT_GUARDRAILS}"
    )
}

/// Builds the factual hint appended when the repeated-success circuit breaker
/// trips after [`FAILURE_STREAK_BREAKER`] identical successes and disables
/// tools for one final wrap-up reply.
pub(super) fn repeated_success_breaker_hint(key: &RepeatKey) -> String {
    let call = repeat_key_call(key);
    format!(
        "The same tool call has returned the exact same result {FAILURE_STREAK_BREAKER} times in a \
         row: {call}. Nothing changed in between. Tool calls are disabled for this final reply. \
         Summarize what you already completed and deliver it to the User. {REPEAT_GUARDRAILS}"
    )
}

/// Builds the fallback reply when a Model still emits tool calls on the
/// repeated-success tool-free wrap-up turn.
pub(super) fn repeated_success_stop_reply(key: &RepeatKey) -> String {
    let call = repeat_key_call(key);
    format!(
        "I stopped because the same tool call kept returning the same result: {call}. I had \
         already read that answer, so repeating it was not making progress."
    )
}

/// Names the repeated call for a hint: the tool, and the arguments that
/// identify it when the call has any.
fn repeat_key_call(key: &RepeatKey) -> String {
    match &key.arguments {
        Some(arguments) => format!(
            "the `{}` tool with `{}`",
            key.tool,
            clip_hint_target(arguments, HINT_ARGUMENTS_CHARS)
        ),
        None => format!("the `{}` tool", key.tool),
    }
}

/// Clips a long target to a bounded hint length without splitting a character.
fn clip_hint_target(target: &str, limit: usize) -> String {
    if target.chars().count() <= limit {
        return target.to_owned();
    }
    let mut clipped: String = target.chars().take(limit).collect();
    clipped.push('…');
    clipped
}

/// Attaches a factual hint to `messages`, merging into a trailing `User`
/// message so consecutive `user` turns are never emitted.
fn with_user_hint(mut messages: Vec<Message>, hint: &str) -> Vec<Message> {
    if let Some(last) = messages
        .last_mut()
        .filter(|message| message.role == crate::model::Role::User)
    {
        let content = last.content.get_or_insert_default();
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(hint);
    } else {
        messages.push(Message::user(hint));
    }
    messages
}

fn failure_outcome(failure: &ModelFailure, usage: Usage) -> RunOutcome {
    let partial = failure
        .partial_text
        .as_deref()
        .filter(|text| !text.trim().is_empty());
    RunOutcome::Reply {
        text: partial.map_or_else(
            || format!("I could not answer: {}", failure.detail),
            str::to_owned,
        ),
        usage: usage + failure.usage,
        succeeded: false,
        error_code: failure.error_code,
        error: Some(format!("I could not answer: {}", failure.detail)),
    }
}
