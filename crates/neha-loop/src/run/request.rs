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
    Anchor, Fingerprint, context_threshold, fingerprinted, input_budget, is_smaller_than_sent,
    may_compact, project_for_model, projection_chars_and_picture_bytes, prompt_tokens,
    retain_tokens, slim_for_overflow_for_budget, wire_max_output, with_system,
};
use super::resume::PreparedStep;
use super::{
    CompactionMode, FAILURE_STREAK_BREAKER, FAILURE_STREAK_THRESHOLD, FailureKind,
    FailureSignature, FailureStreak, LongRunCheckpoint, LoopError, REPEAT_STREAK_THRESHOLD,
    Recorder, RepeatKey, RepeatStreak, RunOutcome, Runtime,
};

/// The maximum automatic retries inside one Run when a reply is cut off at the
/// single-response output limit before completing a tool call or producing text.
const MAX_TRUNCATED_RETRIES: u8 = 2;

/// The minimum number of new non-whitespace characters a prose continuation
/// must add before another `Truncated` failure counts as progress.
const MIN_PROSE_CONTINUATION_PROGRESS_CHARS: usize = 16;

/// The longest tail of the accumulated prose whose overlap with the next chunk
/// is removed when stitching a continuation.
const MAX_PROSE_OVERLAP_CHARS: usize = 120;

/// The shortest overlap between two prose chunks that is treated as repeated
/// text rather than a genuine boundary.
const MIN_PROSE_OVERLAP_CHARS: usize = 4;

/// The one-shot hint appended after a long prose reply is cut off, asking the
/// Model to continue seamlessly from the stop point in the same Run.
const PROSE_CONTINUATION_HINT: &str = "Your previous reply was cut off by the \
single-response output limit. Continue directly from the exact point where it \
stopped: do not apologize, do not repeat or summarize what you already wrote, \
and do not start over.";

/// The one-shot hint appended when a reply ran web activities but returned no
/// visible text, asking for one concise answer based on what it already read.
const WEB_EMPTY_REPLY_NUDGE: &str = "You completed web searches or page reads \
but produced no visible reply text. Based on the information you already \
found, reply concisely to the User now; do not leave the reply empty or \
output NO_REPLY.";

/// The maximum step-level zero-model slim retries when a Provider keeps
/// refusing the request as too large.
const MAX_OVERFLOW_SLIM_RETRIES: u8 = 2;

/// What one accepted overflow slim retry shrank, so a later rebuild of the
/// same step's projection (a silent nudge, a Steer preemption, a truncation
/// retry) replays the same bounds instead of re-inflating the request.
#[derive(Clone, Copy)]
struct OverflowSlimState {
    /// Target input token budget; a second slim retry tightens it further.
    target_budget: Option<u32>,
    /// Character count of the request the Provider refused.
    sent_chars: u64,
    /// Picture bytes of the request the Provider refused.
    sent_pic_bytes: u64,
    /// Estimated tokens of the request the Provider refused.
    sent_estimate: u32,
    /// Whether the refused request carried a Provider-native continuation.
    sent_has_continuation: bool,
}

/// The maximum Pre-Text Steer preemptions allowed on one step.
const MAX_STEER_PREEMPTS_PER_STEP: u8 = 1;

/// The maximum Pre-Text Steer preemptions allowed across an entire Run.
const MAX_STEER_PREEMPTS_PER_RUN: u8 = 3;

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
    /// Keep the tool declarations attached for wire compatibility and cache
    /// reuse, but tell the Provider not to invoke any tool on this turn.
    pub(super) disable_tools: bool,
    /// The vendor-native web tools this step enables, when the Space's web
    /// routing chose native search.
    pub(super) native_web_search: Option<NativeWebSearchSpec>,
    /// How long-run step checkpoints frame their reminder for this Run.
    pub(super) long_run_checkpoint: LongRunCheckpoint,
    /// Whether this Run has already succeeded in starting a background process.
    pub(super) started_background_process: bool,
    /// Optional one-shot budget wrap-up reminder when approaching a Run limit.
    pub(super) budget_hint: Option<String>,
}

/// The run state one fresh Model request advances.
pub(super) struct RequestState<'a> {
    pub(super) messages: &'a mut Vec<Message>,
    /// Where the static prefix of the current system Message ends, in bytes.
    pub(super) static_system_bytes: &'a mut Option<usize>,
    pub(super) usage: &'a mut Usage,
    pub(super) anchor: &'a mut Option<Anchor>,
    /// Whether this Run already tried the proactive pressure compaction.
    pub(super) compacted: &'a mut bool,
    /// Whether this Run already tried the passive `ContextTooLong` recovery.
    pub(super) overflow_compacted: &'a mut bool,
    /// Whether this Run already nudged a silent reply across any step.
    pub(super) silent_nudged: &'a mut bool,
    /// How many automatic output-truncation recovery retries this Run has spent.
    pub(super) truncation_retries: &'a mut u8,
    /// How many Pre-Text Steer preemptions this Run has spent.
    pub(super) steer_preempts: &'a mut u8,
    pub(super) continuation: &'a mut Option<Continuation>,
    /// The Run's consecutive-failure streak, cleared when a Steer changes what
    /// the Model should do next.
    pub(super) failure: &'a mut FailureStreak,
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
        disable_tools,
        native_web_search,
        long_run_checkpoint,
        started_background_process,
        budget_hint,
    } = config;
    let RequestState {
        messages,
        static_system_bytes,
        usage,
        anchor,
        compacted,
        overflow_compacted,
        silent_nudged,
        truncation_retries,
        steer_preempts,
        continuation,
        failure,
        repeat,
    } = state;

    // A Message that steered this Run joins the request at its step boundary,
    // after the results of the step before it. Its pictures share the trigger's
    // turn budget. The reply records the Messages it read, so a steer that lands
    // after this request stays for the next step.
    let mut steers = recorder
        .steers_for_request(messages, reads_images, &[])
        .await?;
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
        // direction changed, so an earlier failure or idle loop is history
        // rather than the state the Model is still in. Any hint the last step
        // queued goes with it, because this request would otherwise remind the
        // Model about work the User just replaced. A tripped breaker is not
        // cleared this way: it is how the Run ends, and the last reply still
        // owes the User the reason it stopped.
        if !failure.is_tripped() {
            failure.clear();
        }
        if !repeat.is_tripped() {
            repeat.clear();
        }
    }
    // Taken after the Steer check above, which cleared both streaks: a Steer
    // that arrived for this very request replaced what the Run was doing, so a
    // reminder about the work it replaced must not ride along. Read here rather
    // than held in the config because the overflow and truncation retries
    // rebuild the projection and must carry them.
    let long_run_hint = if consumed_steers.is_empty() && !disable_tools {
        long_run_checkpoint_hint(step, tools, long_run_checkpoint, started_background_process)
    } else {
        None
    };
    let mut failure_hint = [failure.take_hint(), repeat.take_hint(), long_run_hint]
        .into_iter()
        .flatten()
        .reduce(|mut combined, part| {
            combined.push_str("\n\n");
            combined.push_str(&part);
            combined
        });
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
        *static_system_bytes = recorder.instruction_static_bytes().await;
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
    // Whether the projection `project_for_model` built still derives from the
    // anchored prefix. A compaction drops the anchor, so a retry that rebuilds
    // the sent Messages counts them from zero like the loop did.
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
        let rebuilt_static = compaction.static_system_bytes;
        let rebuilt_system = compaction.system.is_some();
        *messages = with_system(messages, compaction);
        if rebuilt_system {
            *static_system_bytes = rebuilt_static;
        }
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
    // Read any transient per-request reminder *after* pressure compaction so a
    // compaction on this step can immediately re-anchor the live Task state on
    // the compacted request itself.
    if !disable_tools && let Some(reminder) = recorder.step_reminder().await? {
        match &mut failure_hint {
            Some(existing) => {
                existing.push_str("\n\n");
                existing.push_str(&reminder);
            }
            None => failure_hint = Some(reminder),
        }
    }
    // A one-shot sentence a resumed Run owes this request rides the projection
    // only: it is not a Message of the history, and the next request does not
    // read it again.
    let note = recorder.one_shot_note().await?;
    if let Some(note) = note.as_deref() {
        projection.push_message(Message::user(note));
    }
    // A repeated tool failure the last step observed rides this projection
    // only, like the one-shot note, and merges onto a trailing User turn so
    // strict role-alternation Providers never see consecutive user messages.
    if let Some(hint) = failure_hint.as_deref() {
        projection.append_user_hint(hint, tools);
    }
    // A budget wrap-up reminder stays attached even if a Steer preempts this
    // request: a Steer changes direction, never the Run's budget ceiling.
    if let Some(hint) = budget_hint.as_deref() {
        projection.append_user_hint(hint, tools);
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
    // The overflow last-resort slim accepted on this step, replayed by every
    // rebuild of the projection so a subsequent silent nudge or truncation
    // retry keeps the slimmed shape instead of re-inflating pictures, oversized
    // results, or long text bodies.
    let mut overflow_slim: Option<OverflowSlimState> = None;
    // How many zero-model slim retries this step has spent on Provider
    // `context_too_large` refusals. The Run-level compaction slot is tracked
    // separately, so a refusal still gets the slim after the slot is spent.
    let mut overflow_slim_retries = 0u8;
    // The one-shot silent-reply nudge active on this step's retries, kept so a
    // subsequent overflow or truncation rebuild still carries it.
    let mut active_silent_nudge: Option<String> = None;
    // Prose accumulated across in-run continuations after a long-reply
    // truncation. It survives every later failure so an early draft is never
    // lost.
    let mut accumulated_prose: Option<String> = None;
    // Whether the request just sent was the prose-continuation shape
    // `[..., assistant(accumulated_prose), user(PROSE_CONTINUATION_HINT)]`.
    // A rebuild from the raw history (Steer, overflow recovery, tool/thinking
    // retry, silent nudge) resets this so a fresh full answer is not prefixed
    // with the earlier draft.
    let mut request_carries_prose = false;
    let mut preempts_this_step = 0u8;
    let rebuild_projection = |messages: &[Message],
                              anchor: Option<&Anchor>,
                              rebuild_with_anchor: bool,
                              overflow_slim: Option<&OverflowSlimState>,
                              step_failure_hint: Option<&str>,
                              silent_nudge: Option<&str>| {
        let mut rebuilt = project_for_model(
            messages,
            tools,
            rebuild_with_anchor.then_some(anchor).flatten(),
            context_window,
            max_output,
            reads_images,
        );
        if let Some(note) = note.as_deref() {
            rebuilt.push_message(Message::user(note));
        }
        if let Some(hint) = step_failure_hint {
            rebuilt.append_user_hint(hint, tools);
        }
        if let Some(hint) = budget_hint.as_deref() {
            rebuilt.append_user_hint(hint, tools);
        }
        if let Some(nudge) = silent_nudge {
            rebuilt.append_user_hint(nudge, tools);
        }
        if let Some(slim) = overflow_slim {
            slim_for_overflow_for_budget(
                &mut rebuilt,
                tools,
                slim.target_budget,
                slim.sent_chars,
                slim.sent_pic_bytes,
                slim.sent_estimate,
                slim.sent_has_continuation,
            );
        }
        rebuilt
    };
    let reply = loop {
        // Compaction and a context-too-large retry can both wait on the record.
        // Recheck immediately before every request, including the retried one,
        // rather than only at step top.
        if recorder.draining().await {
            return Ok(RequestStep::Finished(RunOutcome::Draining));
        }
        if let Some(outcome) = budget_outcome(recorder, *usage).await {
            let outcome = match outcome {
                RunOutcome::Reply {
                    text,
                    usage,
                    succeeded,
                    error_code,
                    error,
                } if accumulated_prose
                    .as_deref()
                    .is_some_and(|prefix| !prefix.trim().is_empty()) =>
                {
                    RunOutcome::Reply {
                        text: accumulated_prose.clone().unwrap_or_default(),
                        usage,
                        succeeded,
                        error_code,
                        error: error.or(Some(text)),
                    }
                }
                outcome => outcome,
            };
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
        // Measure the refused request in the same unanchored heuristic unit
        // space that overflow retry candidates use, so an anchored Provider
        // count that runs below the heuristic cannot mask a picture-only drop.
        let sent_estimate = projection.unanchored_estimate(tools);
        // Whether the request carried a Provider-native continuation: dropping
        // one is a third way a retry sheds input, even when the text and the
        // pictures stay the same size.
        let sent_has_continuation = continuation.is_some();
        let sent_messages = std::mem::take(&mut projection.messages);
        let can_preempt = !disable_tools
            && accumulated_prose.is_none()
            && preempts_this_step < MAX_STEER_PREEMPTS_PER_STEP
            && *steer_preempts < MAX_STEER_PREEMPTS_PER_RUN;
        let attempt = model.complete(ModelRequest {
            messages: sent_messages,
            tools: tools.to_vec(),
            max_output: wire_output,
            thinking,
            continuation: continuation.clone(),
            allow_empty: active_silent_nudge.is_none()
                && (allow_empty || runtime.may_finish_silently()),
            disable_tools,
            native_web_search,
            static_system_bytes: *static_system_bytes,
        });
        let attempt_outcome = if can_preempt {
            let preempt = recorder.wait_for_steer_preemption(&consumed_steers);
            race_model_or_preempt(attempt, preempt).await
        } else {
            AttemptRace::Completed(attempt.await)
        };
        let model_result = match attempt_outcome {
            AttemptRace::Completed(result) => result,
            AttemptRace::Preempted => {
                preempts_this_step += 1;
                *steer_preempts += 1;
                recorder.note_steer_preemption(step, u64::from(projection.estimate));
                if recorder.draining().await {
                    return Ok(RequestStep::Finished(RunOutcome::Draining));
                }
                if recorder.cancelled().await {
                    return Ok(RequestStep::Finished(RunOutcome::Cancelled));
                }
                let mut fresh_steers = recorder
                    .steers_for_request(messages, reads_images, &consumed_steers)
                    .await?;
                fresh_steers.retain(|steer| !consumed_steers.contains(&steer.message));
                if !reads_images {
                    for steer in &mut fresh_steers {
                        steer.pictures.clear();
                    }
                }
                if !fresh_steers.is_empty() {
                    for steer in &mut fresh_steers {
                        consumed_steers.push(steer.message);
                        messages.push(
                            Message::user(steer.text.clone())
                                .with_pictures(std::mem::take(&mut steer.pictures)),
                        );
                    }
                    if !failure.is_tripped() {
                        failure.clear();
                    }
                    if !repeat.is_tripped() {
                        repeat.clear();
                    }
                    failure_hint = None;
                    truncation_base = None;
                    active_silent_nudge = None;
                }
                debug_assert!(accumulated_prose.is_none() && !request_carries_prose);
                projection = rebuild_projection(
                    messages,
                    anchor.as_ref(),
                    rebuild_with_anchor,
                    overflow_slim.as_ref(),
                    failure_hint.as_deref(),
                    active_silent_nudge.as_deref(),
                );
                continue;
            }
        };
        match model_result {
            Ok(mut reply) => {
                if request_carries_prose {
                    let content = reply.content.clone().unwrap_or_default();
                    let empty_or_sentinel = reply.tool_calls.is_empty()
                        && (content.trim().is_empty()
                            || matches!(
                                crate::silent::classify_final_reply(&content, false),
                                crate::silent::FinalReply::Sentinel(_)
                            ));
                    if empty_or_sentinel {
                        // The continuation had nothing to add: keep the prose
                        // already produced and finish normally, without
                        // treating it as a silent/empty reply.
                        reply.content = accumulated_prose.take();
                        break (reply, sent_prefix);
                    }
                    if let Some(prefix) = accumulated_prose.take() {
                        let (combined, _) = stitch_prose_continuation(&prefix, &content);
                        reply.content = Some(combined);
                    }
                }
                // Guard against silent-reply mistakes with a single retry:
                // 1. A Run that cannot end silently (`!may_end_silently`) wrote
                //    only the internal `NO_REPLY` sentinel instead of an
                //    answer: nudge once unless a newer User steer is already
                //    waiting to be read on the next step.
                // 2. A Run admitted for silence (`allow_silent`) answered
                //    silently after reading a finished Subagent's work that the
                //    User is waiting on: ask the Space for its delivery nudge.
                // 3. A reply that ran web activities but produced no visible
                //    text would otherwise end as an empty reply: nudge it once
                //    in the same Run to answer from what it already found.
                if reply.tool_calls.is_empty()
                    && !*silent_nudged
                    && let Some(nudge) = Box::pin(resolve_silent_nudge(
                        runtime.may_finish_silently(),
                        recorder,
                        allow_silent,
                        reply.content.as_deref().unwrap_or(""),
                        &consumed_steers,
                        &consumed_deliveries,
                        !reply.web_activities.is_empty(),
                    ))
                    .await
                {
                    *silent_nudged = true;
                    active_silent_nudge = Some(nudge);
                    truncation_base = None;
                    request_carries_prose = false;
                    // Discard any partial text streamed to live voice TTS from
                    // the rejected silent attempt before retrying.
                    model.reset_text_stream();
                    // The silent reply was paid for, so its usage stays
                    // even though the reply itself is not recorded: the
                    // retry's usage is added on top when it answers.
                    *usage += reply.usage;
                    projection = rebuild_projection(
                        messages,
                        anchor.as_ref(),
                        rebuild_with_anchor,
                        overflow_slim.as_ref(),
                        failure_hint.as_deref(),
                        active_silent_nudge.as_deref(),
                    );
                    continue;
                }
                // Any remaining draft belongs to an earlier, replaced
                // request; a fresh answer is never prefixed with it. A failure
                // still preserves the draft through `failure_outcome`.
                let _ = accumulated_prose.take();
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
                    if let Some(prefix) = accumulated_prose.take() {
                        return Ok(RequestStep::Finished(RunOutcome::Reply {
                            text: prefix,
                            usage: *usage + *failure.usage,
                            succeeded: false,
                            error_code: failure.error_code,
                            error: Some(failure.detail),
                        }));
                    }
                    return Ok(RequestStep::Finished(RunOutcome::Reply {
                        text: failure.detail.clone(),
                        usage: *usage + *failure.usage,
                        succeeded: false,
                        error_code: failure.error_code,
                        error: Some(failure.detail),
                    }));
                }
                // A Provider that reports the input as too long gets two
                // independent recoveries, each bounded, and only a projection
                // strictly shorter than the refused one is retried: the same
                // text would be refused again.
                if failure.context_too_large {
                    // 1. A Run-level one-shot passive compaction with no
                    // retained tail. The pressure slot never blocks this
                    // recovery, and the slot is spent before the compaction is
                    // attempted: a compaction that produced nothing must not
                    // send the loop back through this branch.
                    if !*overflow_compacted && may_compact(context_window, max_output) {
                        *overflow_compacted = true;
                        let compaction = recorder
                            .compact(step, messages, tools, CompactionMode::Overflow, 0)
                            .await?;
                        if let Some(compaction) = compaction {
                            let rebuilt_static = compaction.static_system_bytes;
                            let rebuilt_system = compaction.system.is_some();
                            *messages = with_system(messages, compaction);
                            if rebuilt_system {
                                *static_system_bytes = rebuilt_static;
                            }
                            // A successful compaction that already shrinks the
                            // request retries on its own, keeping its
                            // current-turn pictures and retained results intact.
                            let candidate = rebuild_projection(
                                messages,
                                None,
                                false,
                                overflow_slim.as_ref(),
                                failure_hint.as_deref(),
                                active_silent_nudge.as_deref(),
                            );
                            if is_smaller_than_sent(
                                &candidate,
                                sent_chars,
                                sent_pic_bytes,
                                sent_estimate,
                                sent_has_continuation,
                            ) {
                                // The anchor names the count of the request
                                // that was refused, so it must not outlive it.
                                *continuation = None;
                                *anchor = None;
                                truncation_base = None;
                                rebuild_with_anchor = false;
                                if request_carries_prose {
                                    model.reset_text_stream();
                                    request_carries_prose = false;
                                }
                                projection = candidate;
                                continue;
                            }
                        }
                    }
                    // 2. A step-level zero-model slim that may run twice, with
                    // a target tightened on the second try, whether or not the
                    // Run-level compaction slot is already spent. It never
                    // touches the loop's raw Messages or the Record.
                    if overflow_slim_retries < MAX_OVERFLOW_SLIM_RETRIES {
                        let shrink_percent = if overflow_slim_retries == 0 { 80 } else { 60 };
                        let shrink_target =
                            u32::try_from(u64::from(sent_estimate) * shrink_percent / 100)
                                .unwrap_or(u32::MAX)
                                .max(1);
                        let target_budget = match input_budget(context_window, max_output) {
                            Some(budget) => Some(budget.min(shrink_target)),
                            None => Some(shrink_target),
                        };
                        let mut candidate = rebuild_projection(
                            messages,
                            None,
                            false,
                            overflow_slim.as_ref(),
                            failure_hint.as_deref(),
                            active_silent_nudge.as_deref(),
                        );
                        slim_for_overflow_for_budget(
                            &mut candidate,
                            tools,
                            target_budget,
                            sent_chars,
                            sent_pic_bytes,
                            sent_estimate,
                            sent_has_continuation,
                        );
                        if is_smaller_than_sent(
                            &candidate,
                            sent_chars,
                            sent_pic_bytes,
                            sent_estimate,
                            sent_has_continuation,
                        ) {
                            overflow_slim_retries += 1;
                            overflow_slim = Some(OverflowSlimState {
                                target_budget,
                                sent_chars,
                                sent_pic_bytes,
                                sent_estimate,
                                sent_has_continuation,
                            });
                            // The anchor and continuation describe the refused
                            // request, so neither outlives it.
                            *continuation = None;
                            *anchor = None;
                            truncation_base = None;
                            rebuild_with_anchor = false;
                            if request_carries_prose {
                                model.reset_text_stream();
                                request_carries_prose = false;
                            }
                            projection = candidate;
                            continue;
                        }
                    }
                }
                // A truncated prose reply (not a tool call, with some text
                // generated) continues silently in the same Run: stitch the
                // partial text into the accumulated prose and ask the Model to
                // resume from the stop point, without resetting the text
                // stream. A repeat cut that adds too few non-whitespace
                // characters stops early rather than spinning.
                if failure.error_code == Some(RunFailureCode::Truncated)
                    && !failure.truncated_tool_call
                    && failure
                        .partial_text
                        .as_deref()
                        .is_some_and(|text| !text.trim().is_empty())
                {
                    let was_continuing = request_carries_prose && accumulated_prose.is_some();
                    let (combined, added_non_whitespace) = stitch_prose_continuation(
                        if was_continuing {
                            accumulated_prose.as_deref().unwrap_or_default()
                        } else {
                            ""
                        },
                        failure.partial_text.as_deref().unwrap_or_default(),
                    );
                    accumulated_prose = Some(combined);
                    if was_continuing
                        && added_non_whitespace < MIN_PROSE_CONTINUATION_PROGRESS_CHARS
                    {
                        return Ok(RequestStep::Finished(failure_outcome(
                            &failure,
                            *usage,
                            accumulated_prose.as_deref(),
                        )));
                    }
                    if *truncation_retries < MAX_TRUNCATED_RETRIES {
                        *truncation_retries += 1;
                        *usage += *failure.usage;
                        let base = truncation_base
                            .get_or_insert_with(|| {
                                rebuild_projection(
                                    messages,
                                    anchor.as_ref(),
                                    rebuild_with_anchor,
                                    overflow_slim.as_ref(),
                                    failure_hint.as_deref(),
                                    active_silent_nudge.as_deref(),
                                )
                                .messages
                            })
                            .clone();
                        let mut continuation_messages = base;
                        continuation_messages.push(Message::assistant(
                            accumulated_prose.clone().unwrap_or_default(),
                        ));
                        continuation_messages.push(Message::user(PROSE_CONTINUATION_HINT));
                        *continuation = None;
                        projection.replace_messages(continuation_messages, tools);
                        request_carries_prose = true;
                        continue;
                    }
                    return Ok(RequestStep::Finished(failure_outcome(
                        &failure,
                        *usage,
                        accumulated_prose.as_deref(),
                    )));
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
                    && (failure.truncated_tool_call
                        || failure
                            .partial_text
                            .as_deref()
                            .is_none_or(|text| text.trim().is_empty()))
                    && *truncation_retries < MAX_TRUNCATED_RETRIES
                {
                    model.reset_text_stream();
                    *truncation_retries += 1;
                    *usage += *failure.usage;
                    let base = truncation_base
                        .get_or_insert_with(|| {
                            rebuild_projection(
                                messages,
                                anchor.as_ref(),
                                rebuild_with_anchor,
                                overflow_slim.as_ref(),
                                failure_hint.as_deref(),
                                active_silent_nudge.as_deref(),
                            )
                            .messages
                        })
                        .clone();
                    let attempt = *truncation_retries;
                    let hint = truncation_retry_hint(
                        wire_output,
                        if disable_tools { &[] } else { tools },
                        failure.truncated_tool_call,
                        (!failure.truncated_tool_call
                            && failure
                                .partial_text
                                .as_deref()
                                .is_none_or(|text| text.trim().is_empty()))
                        .then_some(failure.partial_reasoning.as_deref())
                        .flatten(),
                        failure.truncated_tool_name.as_deref(),
                        attempt,
                    );
                    projection.replace_messages(with_user_hint(base, &hint), tools);
                    request_carries_prose = false;
                    continue;
                }
                return Ok(RequestStep::Finished(failure_outcome(
                    &failure,
                    *usage,
                    accumulated_prose.as_deref(),
                )));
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

/// One-shot hint when a Model writes only `NO_REPLY` on a Run that must
/// produce a visible answer to the User.
const NON_SILENT_SENTINEL_NUDGE: &str = "This turn requires a visible reply to the User; do not answer with NO_REPLY. Reply briefly with your answer, what you did, or the current status.";

/// Resolves the one-shot nudge sentence when a tool-call-free reply tries to
/// stay silent (`NO_REPLY` or empty), or returns `None` when no retry is owed.
///
/// Kept as a separate helper and boxed at the call site so its `.await` states
/// do not inflate `request_step`'s debug future stack frame.
async fn resolve_silent_nudge<R: Recorder>(
    runtime_may_finish_silently: bool,
    recorder: &mut R,
    allow_silent: bool,
    content: &str,
    consumed_steers: &[Id],
    consumed_deliveries: &[Id],
    has_web_activities: bool,
) -> Option<String> {
    let is_sentinel = matches!(
        crate::silent::classify_final_reply(content, false),
        crate::silent::FinalReply::Sentinel(_)
    );
    if is_sentinel {
        let may_end_silently =
            runtime_may_finish_silently || (allow_silent && recorder.may_end_silently().await);
        if !may_end_silently {
            if recorder.has_unread_steers(consumed_steers).await {
                None
            } else {
                Some(NON_SILENT_SENTINEL_NUDGE.to_owned())
            }
        } else if allow_silent && !recorder.has_unread_steers(consumed_steers).await {
            recorder.silent_reply_nudge(consumed_deliveries).await
        } else {
            None
        }
    } else if content.trim().is_empty() && has_web_activities {
        let may_end_silently =
            runtime_may_finish_silently || (allow_silent && recorder.may_end_silently().await);
        if !may_end_silently {
            if recorder.has_unread_steers(consumed_steers).await {
                None
            } else {
                Some(WEB_EMPTY_REPLY_NUDGE.to_owned())
            }
        } else if allow_silent && !recorder.has_unread_steers(consumed_steers).await {
            recorder.silent_reply_nudge(consumed_deliveries).await
        } else {
            None
        }
    } else if allow_silent
        && matches!(
            crate::silent::classify_final_reply(content, true),
            crate::silent::FinalReply::Silent
        )
    {
        let may_end_silently = runtime_may_finish_silently || recorder.may_end_silently().await;
        if may_end_silently && !recorder.has_unread_steers(consumed_steers).await {
            recorder.silent_reply_nudge(consumed_deliveries).await
        } else {
            None
        }
    } else {
        None
    }
}

/// The outcome of a final reply.
pub(super) fn final_reply(content: Option<String>, usage: Usage, allow_silent: bool) -> RunOutcome {
    let text = content.unwrap_or_default();
    let empty_or_sentinel = text.trim().is_empty()
        || matches!(
            crate::silent::classify_final_reply(&text, allow_silent),
            crate::silent::FinalReply::Sentinel(_)
        );
    if empty_or_sentinel && !allow_silent {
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

/// Step milestones at which a long single-turn tool loop receives a calm,
/// one-shot checkpoint hint so it considers delegating or delivering a working
/// draft instead of running unboundedly without replying.
const INTERACTIVE_BG_CHECKPOINT_FIRST: u32 = 8;
const INTERACTIVE_BG_CHECKPOINT_SECOND: u32 = 20;
const LONG_RUN_CHECKPOINT_FIRST: u32 = 25;
const LONG_RUN_CHECKPOINT_SECOND: u32 = 60;

/// Returns a one-shot checkpoint hint when a Run reaches a long consecutive
/// step milestone without replying.
pub(super) fn long_run_checkpoint_hint(
    step: u32,
    tools: &[ToolSpec],
    long_run_checkpoint: LongRunCheckpoint,
    started_background_process: bool,
) -> Option<String> {
    let has_process_start = tools
        .iter()
        .any(|tool| tool.name == neha::tool::PROCESS_START);
    let at_milestone = match long_run_checkpoint {
        LongRunCheckpoint::Interactive if has_process_start => matches!(
            step,
            INTERACTIVE_BG_CHECKPOINT_FIRST
                | INTERACTIVE_BG_CHECKPOINT_SECOND
                | LONG_RUN_CHECKPOINT_SECOND
        ),
        LongRunCheckpoint::Interactive
        | LongRunCheckpoint::NoBackground
        | LongRunCheckpoint::Subagent => {
            step == LONG_RUN_CHECKPOINT_FIRST || step == LONG_RUN_CHECKPOINT_SECOND
        }
    };
    if !at_milestone {
        return None;
    }
    match long_run_checkpoint {
        LongRunCheckpoint::Subagent => Some(format!(
            "This Subagent Run has reached step {step}. Before continuing, evaluate whether you \
             already have enough to return a concise final answer to the parent Bot. This is a \
             temporary runtime reminder for this turn only; do not save it to Memory or Skills."
        )),
        LongRunCheckpoint::Interactive if has_process_start && !started_background_process => {
            Some(format!(
                "This Run has reached step {step} without replying to the User or starting a \
                 background process. Before continuing, evaluate whether you already have enough \
                 to deliver a working draft or concise progress update—or, if this involves \
                 long-running investigation, builds, or coding work, stop extended local \
                 fact-finding and delegate it to a background process / coding agent via \
                 `process_start` so a single transient Provider drop cannot lose accumulated \
                 work. This is a temporary runtime reminder for this turn only; do not save it \
                 to Memory or Skills."
            ))
        }
        LongRunCheckpoint::Interactive if has_process_start => Some(format!(
            "This Run has reached step {step} without replying to the User. Before continuing, \
             evaluate whether you already have enough to deliver a working draft or concise \
             progress update—if a background process is running with `notify_on_exit`, reply \
             briefly and end your turn to let it wake you. This is a temporary runtime reminder \
             for this turn only; do not save it to Memory or Skills."
        )),
        LongRunCheckpoint::Interactive | LongRunCheckpoint::NoBackground => Some(format!(
            "This Run has reached step {step} without replying to the User. Before continuing, \
             evaluate whether you already have enough to deliver a working draft, concise \
             progress update, or final answer. This is a temporary runtime reminder for this \
             turn only; do not save it to Memory or Skills."
        )),
    }
}

/// Outcome of racing one Model attempt against a Pre-Text Steer preemption.
enum AttemptRace<T> {
    Completed(T),
    Preempted,
}

/// Polls `attempt` before `preempt`, resolving to `Completed` when both are
/// ready in the same poll so a finished Model reply is never discarded.
async fn race_model_or_preempt<T, F, P>(attempt: F, preempt: P) -> AttemptRace<T>
where
    F: std::future::Future<Output = T>,
    P: std::future::Future<Output = ()>,
{
    let mut attempt = std::pin::pin!(attempt);
    let mut preempt = std::pin::pin!(preempt);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(output) = attempt.as_mut().poll(cx) {
            return std::task::Poll::Ready(AttemptRace::Completed(output));
        }
        if preempt.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(AttemptRace::Preempted);
        }
        std::task::Poll::Pending
    })
    .await
}

/// The longest tail of a prior reasoning draft shown back to the Model on a
/// truncation retry so it does not start over.
const MAX_CONTINUATION_REASONING_CHARS: usize = 4_000;

/// Builds the factual recovery hint appended when a reply is cut off before
/// completing its tool call or producing reply text.
///
/// When the Provider reported the reasoning the model had produced before a
/// pure-thinking truncation, the tail of that draft rides the hint so the Model
/// can continue from where it stopped instead of burning the same budget
/// again. The draft is escaped so text the Model wrote cannot close the block
/// it is shown inside.
fn truncation_retry_hint(
    wire_output: Option<u32>,
    tools: &[ToolSpec],
    truncated_tool_call: bool,
    partial_reasoning: Option<&str>,
    truncated_tool_name: Option<&str>,
    attempt: u8,
) -> String {
    let limit = wire_output.map_or_else(String::new, |tokens| format!(" ({tokens} tokens)"));
    if !truncated_tool_call {
        let tightened = attempt >= MAX_TRUNCATED_RETRIES;
        if let Some(reasoning) = partial_reasoning.filter(|text| !text.trim().is_empty()) {
            let draft = reasoning_draft_tail(reasoning);
            let closing = if tightened {
                "Do not repeat or re-derive this reasoning. Stop expanding your reasoning now \
                 and immediately produce your core answer or one minimal next step."
            } else {
                "Do not repeat or re-derive this reasoning. Keep any remaining reasoning brief \
                 and immediately produce your answer or one small next step."
            };
            return format!(
                "Your previous reply hit the single-response output limit{limit} during internal \
                 reasoning before producing any text or tool call, so nothing was executed. Here \
                 is the end of your own prior reasoning draft so you do not start over:\n\
                 <prior-reasoning-draft>\n{draft}\n</prior-reasoning-draft>\n\
                 {closing}"
            );
        }
        let closing = if tightened {
            "Stop expanding your internal reasoning; immediately produce your core answer or \
             one minimal next step now."
        } else {
            "Keep your internal reasoning brief and direct, and either give your answer now or \
             take one small next step."
        };
        return format!(
            "Your previous reply hit the single-response output limit{limit} during internal \
             reasoning before producing any text or tool call, so nothing was executed. {closing}"
        );
    }
    let has_write_file = tools.iter().any(|tool| tool.name == neha::tool::WRITE_FILE);
    if truncated_tool_name == Some("present_widget") {
        if attempt >= MAX_TRUNCATED_RETRIES {
            return format!(
                "Your previous reply was cut off at the single-response output limit{limit} \
                 while calling `present_widget`, so nothing from it was executed. Give the \
                 User a concise written answer or a small lightweight diagram first, and do \
                 not output another large HTML widget payload."
            );
        }
        if has_write_file {
            return format!(
                "Your previous reply was cut off at the single-response output limit{limit} \
                 while calling `present_widget`, so nothing from it was executed. The inline \
                 HTML payload exceeded the single-response limit. Simplify the visual into one \
                 focused compact view, or write the HTML in parts with \
                 `write_file(..., append: true)` and deliver it as a standalone Page with \
                 `neha page save`."
            );
        }
        return format!(
            "Your previous reply was cut off at the single-response output limit{limit} \
             while calling `present_widget`, so nothing from it was executed. The inline \
             HTML payload exceeded the single-response limit. Simplify the visual into one \
             focused compact view, or split the explanation into smaller steps."
        );
    }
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

/// Stitches a continued prose chunk onto the accumulated text, removing the
/// longest repeated boundary (4..=120 characters) so no overlap is duplicated.
/// Returns the combined text and the number of new non-whitespace characters
/// the chunk actually added.
fn stitch_prose_continuation(existing: &str, next: &str) -> (String, usize) {
    if existing.is_empty() {
        let added = next.chars().filter(|ch| !ch.is_whitespace()).count();
        return (next.to_owned(), added);
    }
    if next.is_empty() {
        return (existing.to_owned(), 0);
    }
    let existing_chars: Vec<char> = existing.chars().collect();
    let next_chars: Vec<char> = next.chars().collect();
    let max_overlap = MAX_PROSE_OVERLAP_CHARS
        .min(existing_chars.len())
        .min(next_chars.len());
    let mut overlap = 0usize;
    for len in (MIN_PROSE_OVERLAP_CHARS..=max_overlap).rev() {
        if existing_chars[existing_chars.len() - len..] == next_chars[..len] {
            overlap = len;
            break;
        }
    }
    let added = next_chars[overlap..]
        .iter()
        .filter(|ch| !ch.is_whitespace())
        .count();
    let mut combined = existing.to_owned();
    combined.extend(&next_chars[overlap..]);
    (combined, added)
}

/// Returns the tail of a prior reasoning draft, escaped so the Model cannot
/// close the draft block early and marked when earlier reasoning was omitted.
fn reasoning_draft_tail(reasoning: &str) -> String {
    let chars = reasoning.chars().count();
    let body = if chars > MAX_CONTINUATION_REASONING_CHARS {
        format!(
            "[... earlier reasoning omitted ...]\n{}",
            reasoning
                .chars()
                .skip(chars - MAX_CONTINUATION_REASONING_CHARS)
                .collect::<String>()
        )
    } else {
        reasoning.to_owned()
    };

    escape_prior_reasoning_draft(&body)
}

/// Escapes every case-insensitive `</prior-reasoning-draft` so text the Model
/// wrote cannot close the block it is being shown inside.
fn escape_prior_reasoning_draft(text: &str) -> String {
    const CLOSE: &str = "</prior-reasoning-draft";
    let lowered = text.to_ascii_lowercase();
    let mut escaped = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(offset) = lowered[cursor..].find(CLOSE) {
        let start = cursor + offset;
        escaped.push_str(&text[cursor..start]);
        escaped.push_str("&lt;");
        // Skip the `<` the replacement stands for; the rest is copied as is.
        cursor = start + 1;
    }
    escaped.push_str(&text[cursor..]);

    escaped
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

fn failure_outcome(
    failure: &ModelFailure,
    usage: Usage,
    accumulated_prose: Option<&str>,
) -> RunOutcome {
    let partial = accumulated_prose
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            failure
                .partial_text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
        });
    RunOutcome::Reply {
        text: partial.map_or_else(
            || format!("I could not answer: {}", failure.detail),
            str::to_owned,
        ),
        usage: usage + *failure.usage,
        succeeded: false,
        error_code: failure.error_code,
        error: Some(format!("I could not answer: {}", failure.detail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_owned(),
            description: String::new(),
            parameters: serde_json::json!({ "type": "object", "properties": {} }),
        }
    }

    #[test]
    fn long_run_checkpoint_hint_fires_only_at_milestones_and_adapts_to_mode() {
        let with_bg = [tool(neha::tool::PROCESS_START)];
        let without_bg = [tool(neha::tool::READ_FILE)];

        for step in [1, 7, 9, 15, 19, 21, 25, 35, 59, 61, 120] {
            assert_eq!(
                long_run_checkpoint_hint(step, &with_bg, LongRunCheckpoint::Interactive, false),
                None,
                "interactive with process_start should not fire at step {step}"
            );
        }
        // Interactive Runs without `process_start` (SSH-only or no-Computer)
        // keep the (25, 60) milestones instead of shifting to step 8.
        for step in [1, 8, 15, 20, 24, 26, 35, 59, 61, 120] {
            assert_eq!(
                long_run_checkpoint_hint(step, &without_bg, LongRunCheckpoint::Interactive, false),
                None,
                "interactive without process_start should not fire at step {step}"
            );
        }
        for mode in [LongRunCheckpoint::NoBackground, LongRunCheckpoint::Subagent] {
            for step in [1, 8, 15, 20, 24, 26, 35, 59, 61, 120] {
                assert_eq!(long_run_checkpoint_hint(step, &with_bg, mode, false), None);
            }
        }

        // Before any background `process_start` succeeds, an interactive Run
        // gets an early step-8 delegation checkpoint.
        let interactive_not_started =
            long_run_checkpoint_hint(8, &with_bg, LongRunCheckpoint::Interactive, false)
                .expect("step 8 milestone");
        assert!(interactive_not_started.contains("reached step 8"));
        assert!(interactive_not_started.contains("stop extended local fact-finding"));
        assert!(interactive_not_started.contains("`process_start`"));
        assert!(interactive_not_started.contains("do not save it to Memory"));

        let interactive_20 =
            long_run_checkpoint_hint(20, &with_bg, LongRunCheckpoint::Interactive, false)
                .expect("step 20 milestone");
        assert!(interactive_20.contains("reached step 20"));

        // Once a background `process_start` has succeeded, the checkpoint
        // pivots to wrapping up and letting `notify_on_exit` wake the Run.
        let interactive_started =
            long_run_checkpoint_hint(8, &with_bg, LongRunCheckpoint::Interactive, true)
                .expect("step 8 milestone after background process_start");
        assert!(interactive_started.contains("notify_on_exit"));
        assert!(!interactive_started.contains("stop extended local fact-finding"));

        let interactive_no_bg_25 =
            long_run_checkpoint_hint(25, &without_bg, LongRunCheckpoint::Interactive, false)
                .expect("step 25 milestone without process_start");
        assert!(interactive_no_bg_25.contains("reached step 25"));
        assert!(!interactive_no_bg_25.contains("background process"));

        let interactive_no_bg_60 =
            long_run_checkpoint_hint(60, &without_bg, LongRunCheckpoint::Interactive, false)
                .expect("step 60 milestone");
        assert!(interactive_no_bg_60.contains("reached step 60"));
        assert!(interactive_no_bg_60.contains("working draft"));
        assert!(!interactive_no_bg_60.contains("background process"));
        assert!(interactive_no_bg_60.contains("do not save it to Memory"));

        // NoBackground suppresses background delegation advice even when
        // `process_start` is in the tool table.
        let no_bg_25 =
            long_run_checkpoint_hint(25, &with_bg, LongRunCheckpoint::NoBackground, false)
                .expect("no-background step 25 milestone");
        assert!(no_bg_25.contains("reached step 25"));
        assert!(!no_bg_25.contains("background process"));
        assert!(no_bg_25.contains("do not save it to Memory"));

        // Subagent addresses the parent Bot rather than a User and never
        // suggests background delegation.
        let subagent_25 =
            long_run_checkpoint_hint(25, &with_bg, LongRunCheckpoint::Subagent, false)
                .expect("subagent step 25 milestone");
        assert_eq!(
            subagent_25,
            "This Subagent Run has reached step 25. Before continuing, evaluate whether you \
             already have enough to return a concise final answer to the parent Bot. This is a \
             temporary runtime reminder for this turn only; do not save it to Memory or Skills."
        );
        let subagent_60 =
            long_run_checkpoint_hint(60, &without_bg, LongRunCheckpoint::Subagent, false)
                .expect("subagent step 60 milestone");
        assert!(subagent_60.contains("This Subagent Run has reached step 60."));
    }

    #[test]
    fn truncation_retry_hint_distinguishes_reasoning_exhaustion_from_tool_truncation() {
        let with_write = [tool(neha::tool::WRITE_FILE)];
        let reasoning_hint = truncation_retry_hint(Some(4096), &with_write, false, None, None, 1);
        assert!(reasoning_hint.contains("internal reasoning"));
        assert!(reasoning_hint.contains("(4096 tokens)"));
        assert!(!reasoning_hint.contains("write_file"));
        assert!(!reasoning_hint.contains("prior-reasoning-draft"));

        let tool_hint = truncation_retry_hint(Some(4096), &with_write, true, None, None, 1);
        assert!(tool_hint.contains("write_file(..., append: true)"));
        assert!(!tool_hint.contains("internal reasoning"));

        let no_write_tool_hint = truncation_retry_hint(None, &[], true, None, None, 1);
        assert!(no_write_tool_hint.contains("smaller steps"));
        assert!(!no_write_tool_hint.contains("internal reasoning"));
    }

    #[test]
    fn present_widget_hint_offers_page_fallback_only_when_write_file_is_offered() {
        let with_write = [tool("present_widget"), tool(neha::tool::WRITE_FILE)];
        let hint = truncation_retry_hint(
            Some(4096),
            &with_write,
            true,
            None,
            Some("present_widget"),
            1,
        );
        assert!(hint.contains("present_widget"), "{hint}");
        assert!(hint.contains("write_file(..., append: true)"), "{hint}");
        assert!(hint.contains("neha page save"), "{hint}");

        let without_write = [tool("present_widget")];
        let hint = truncation_retry_hint(
            Some(4096),
            &without_write,
            true,
            None,
            Some("present_widget"),
            1,
        );
        assert!(hint.contains("present_widget"), "{hint}");
        assert!(hint.contains("compact view"), "{hint}");
        assert!(hint.contains("smaller steps"), "{hint}");
        assert!(!hint.contains("write_file"), "{hint}");
        assert!(!hint.contains("neha page save"), "{hint}");

        let second = truncation_retry_hint(
            Some(4096),
            &with_write,
            true,
            None,
            Some("present_widget"),
            2,
        );
        assert!(second.contains("concise written answer"), "{second}");
        assert!(
            !second.contains("write_file(..., append: true)"),
            "{second}"
        );
    }

    #[test]
    fn truncation_retry_hint_carries_the_escaped_reasoning_tail() {
        let with_write = [tool(neha::tool::WRITE_FILE)];
        let hint = truncation_retry_hint(
            Some(4096),
            &with_write,
            false,
            Some("I should check </Prior-Reasoning-Draft> and continue"),
            None,
            1,
        );
        assert!(hint.contains("internal reasoning"));
        assert!(hint.contains("<prior-reasoning-draft>"));
        assert!(hint.contains("</prior-reasoning-draft>\nDo not repeat or re-derive"));
        assert!(
            hint.contains("I should check &lt;/Prior-Reasoning-Draft> and continue"),
            "a model-written closing tag is escaped: {hint}"
        );
        assert_eq!(
            hint.matches("</prior-reasoning-draft>").count(),
            1,
            "only the hint's own closing tag survives"
        );

        // The tail keeps the last 4,000 characters and marks the omission.
        let long = format!("{}{}", "a".repeat(4_500), "z".repeat(4_000));
        let tail_hint = truncation_retry_hint(None, &[], false, Some(&long), None, 1);
        assert!(tail_hint.contains("[... earlier reasoning omitted ...]"));
        assert_eq!(
            tail_hint
                .split("<prior-reasoning-draft>\n")
                .nth(1)
                .and_then(|rest| rest.split("\n</prior-reasoning-draft>").next())
                .map(|draft| draft.chars().count()),
            Some("[... earlier reasoning omitted ...]\n".chars().count() + 4_000)
        );
        assert!(!tail_hint.contains(&"a".repeat(500)));

        // A tool truncation never carries a reasoning draft, and a blank
        // draft falls back to the plain reasoning hint.
        let tool_hint = truncation_retry_hint(None, &[], true, Some("reasoning"), None, 1);
        assert!(!tool_hint.contains("prior-reasoning-draft"));
        let blank = truncation_retry_hint(None, &[], false, Some("   \n "), None, 1);
        assert!(!blank.contains("prior-reasoning-draft"));
        assert!(blank.contains("Keep your internal reasoning brief"));
    }
}
