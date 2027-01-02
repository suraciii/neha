//! Read-only context-window composition estimates for one Run.
//!
//! The estimates rebuild the four Model-facing parts from the record and the
//! Hot projection: fixed instructions and tools, memory, conversation and
//! attachments, and earlier action results. They are scaled onto the measured
//! input tokens of the Run's last Step with usage, so the four values always
//! sum to the measured total. Nothing here writes the record or reads Blob
//! bytes.

use std::collections::HashMap;
use std::sync::Arc;

use neha::computer::Picture;
use neha::seq::Seq;
use neha::usage::ProviderScope;
use neha_loop::model::{Message as LoopMessage, ToolCall};
use neha_record::state::{MemoryView, ModelView, RunView, State, StateRef};
use neha_record::store::read::{HistoryRequest, HistorySnapshot};
use neha_record::store::{ProjectedStore, StoredRunMetadata};

use super::prompt::{
    HostedComputerAvailability, MAX_TURN_PICTURES, PriorRunToolTrace, PromptCapabilities,
    append_hosted_computer_availability, apply_run_tool_policy, history_cursors_from_snapshot,
    history_memory_window, history_messages_from_snapshot, insert_prior_tool_traces,
    is_vision_image, memory_prompt_for_entries,
    prompt_for_with_previews_and_memories_and_locale_and_capabilities_for_run_view,
    retain_channel_plain_text_tools, run_tools_and_skills_with_budget_for_run_view,
    subagent_history_from_snapshot,
};
use crate::run::McpCatalog;

/// The four unscaled estimates, in tokens, for one Run's current context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextEstimates {
    /// Fixed instructions and the offered tool schemas.
    pub fixed: u64,
    /// The applicable memory entries.
    pub memory: u64,
    /// The conversation history and its attachment pointers.
    pub conversation: u64,
    /// Tool calls and results from earlier Steps.
    pub actions: u64,
}

/// The current context composition of one Run, scaled to measured usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBreakdown {
    /// The Step whose input usage measured the current context.
    pub step: u32,
    /// The measured input tokens of that Step.
    pub used: u64,
    /// The Model's context limit in tokens.
    pub limit: u32,
    /// Fixed instructions and tools, scaled to `used`.
    pub fixed: u64,
    /// Memory, scaled to `used`.
    pub memory: u64,
    /// Conversation and attachments, scaled to `used`.
    pub conversation: u64,
    /// Earlier action results, scaled to `used`.
    pub actions: u64,
}

/// Returns the last Step with input usage and its measured input tokens.
///
/// The Run's aggregate `usage` sums every Step of the whole Run and is never
/// the current context size; only a Step's `uncached_input + cache_read +
/// cache_write` is. Output and reasoning tokens are not input.
#[must_use]
pub fn last_usage_step(run: &RunView) -> Option<(u32, u64)> {
    let mut steps: Vec<_> = run.steps.iter().collect();
    steps.sort_by_key(|step| step.index);
    for step in steps.into_iter().rev() {
        let Some(usage) = step.usage else {
            continue;
        };
        let used = usage
            .uncached_input
            .saturating_add(usage.cache_read)
            .saturating_add(usage.cache_write);
        if used > 0 {
            return Some((step.index, used));
        }
    }
    None
}

/// Resolves the Model's context limit for one Run from its stored metadata.
///
/// The resolution is fail-closed: the Run must name a Model, the Bot's bound
/// Model wins only when its name matches and its limit is positive, and
/// otherwise every visible same-name Model (Space scope first, then the
/// acting User's Personal scope, then the Deployment catalog) must agree on
/// one positive limit. A missing name, no match, a zero limit, or two
/// different limits returns `None`.
#[must_use]
pub fn resolve_context_limit(
    state: &State,
    run: &RunView,
    metadata: Option<&StoredRunMetadata>,
    deployment_models: &[ModelView],
) -> Option<u32> {
    resolve_model_context(state, run, metadata, deployment_models).map(|(limit, _)| limit)
}

/// Resolves the Model's context limit and whether it reads inline image pixels.
///
/// The bound Model wins and keeps its own `reads_images`. Without a matching
/// bound Model every visible same-name Model must agree on one positive limit;
/// the limit is kept even when those matches disagree on `reads_images`, which
/// is `true` only when every matching Model supports vision.
fn resolve_model_context(
    state: &State,
    run: &RunView,
    metadata: Option<&StoredRunMetadata>,
    deployment_models: &[ModelView],
) -> Option<(u32, bool)> {
    let model_name = metadata?.model_name.as_str();
    if model_name.is_empty() {
        return None;
    }
    let visible = |model: &ModelView| -> bool {
        match model.scope {
            ProviderScope::Space => true,
            ProviderScope::Personal => {
                state
                    .providers
                    .get(&model.provider)
                    .and_then(|provider| provider.owner)
                    == Some(run.acting)
            }
            ProviderScope::Deployment => false,
        }
    };
    if let Some(bound) = state.bots.get(&run.bot).and_then(|bot| bot.model) {
        if let Some(model) = state.models.get(&bound).filter(|model| visible(model))
            && model.name == model_name
            && model.context_limit > 0
        {
            return Some((model.context_limit, model.reads_images));
        }
        if let Some(model) = deployment_models.iter().find(|model| model.id == bound)
            && model.name == model_name
            && model.context_limit > 0
        {
            return Some((model.context_limit, model.reads_images));
        }
    }
    let mut unique: Option<(u32, bool)> = None;
    let mut consider = |model: &ModelView| -> bool {
        if model.name != model_name || model.context_limit == 0 {
            return true;
        }
        match unique {
            None => {
                unique = Some((model.context_limit, model.reads_images));
                true
            }
            Some((limit, reads_images)) => {
                if limit != model.context_limit {
                    return false;
                }
                unique = Some((limit, reads_images && model.reads_images));
                true
            }
        }
    };
    // Space-scope matches are considered first, then the acting User's own
    // Personal scope, then the Deployment catalog. All matches must agree.
    for model in state
        .models
        .values()
        .filter(|model| model.scope == ProviderScope::Space)
    {
        if !consider(model) {
            return None;
        }
    }
    for model in state
        .models
        .values()
        .filter(|model| model.scope == ProviderScope::Personal && visible(model))
    {
        if !consider(model) {
            return None;
        }
    }
    for model in deployment_models {
        if !consider(model) {
            return None;
        }
    }
    unique
}

/// Scales the four estimates onto `used` with largest-remainder balancing.
///
/// Every estimate is multiplied by `used` in `u128`, floored, and the
/// remaining tokens go one each to the largest fractional remainders (ties
/// keep the fixed order `fixed`, `memory`, `conversation`, `actions`). The
/// returned values are non-negative and always sum to `used`.
#[must_use]
pub fn balance_context(used: u64, estimates: ContextEstimates) -> Option<[u64; 4]> {
    if used == 0 {
        return None;
    }
    let parts = [
        u128::from(estimates.fixed),
        u128::from(estimates.memory),
        u128::from(estimates.conversation),
        u128::from(estimates.actions),
    ];
    let total = parts
        .iter()
        .fold(0u128, |sum, value| sum.saturating_add(*value));
    if total == 0 {
        return None;
    }
    let used = u128::from(used);
    let mut floors = [0u128; 4];
    let mut remainders = [0u128; 4];
    for (index, value) in parts.iter().enumerate() {
        let numerator = used.saturating_mul(*value);
        floors[index] = numerator / total;
        remainders[index] = numerator % total;
    }
    let mut assigned = floors
        .iter()
        .fold(0u128, |sum, value| sum.saturating_add(*value));
    let mut order = [0usize, 1, 2, 3];
    order.sort_by(|left, right| {
        remainders[*right]
            .cmp(&remainders[*left])
            .then_with(|| left.cmp(right))
    });
    let mut remaining = used.saturating_sub(assigned);
    for index in order {
        if remaining == 0 {
            break;
        }
        floors[index] = floors[index].saturating_add(1);
        assigned = assigned.saturating_add(1);
        remaining = used.saturating_sub(assigned);
    }
    Some([
        u64::try_from(floors[0]).unwrap_or(u64::MAX),
        u64::try_from(floors[1]).unwrap_or(u64::MAX),
        u64::try_from(floors[2]).unwrap_or(u64::MAX),
        u64::try_from(floors[3]).unwrap_or(u64::MAX),
    ])
}

/// Estimates one Run's current context composition from the record and Hot
/// state, returning `None` when the Run has no measurable input or its Model
/// limit cannot be resolved deterministically.
pub async fn estimate_context_parts(
    store: &ProjectedStore,
    state: StateRef<'_>,
    run: &RunView,
    metadata: Option<&StoredRunMetadata>,
    deployment_models: &[ModelView],
    hosted_computer_availability: HostedComputerAvailability,
) -> Option<ContextBreakdown> {
    let (step, used) = last_usage_step(run)?;
    let (limit, reads_images) = {
        let guard = state.read().ok()?;
        resolve_model_context(&guard, run, metadata, deployment_models)?
    };
    let mut memories = store
        .reader()
        .bot_memories(run.bot, true)
        .await
        .unwrap_or_default();
    let memory_cutoff = if run.usage_seq > Seq::ZERO {
        run.usage_seq
    } else {
        run.started.unwrap_or(run.seq)
    };
    memories.retain(|memory| memory.seq <= memory_cutoff);
    let conversation = if run.subagent.is_some() {
        subagent_conversation_tokens(store, state, run, step).await?
    } else {
        main_conversation_tokens(
            store,
            state,
            run,
            reads_images,
            hosted_computer_availability,
        )
        .await?
    };
    let channel_plain_text = store
        .channels()
        .channel_run_origin(run.id)
        .await
        .ok()
        .flatten()
        .is_some();
    let fixed = estimate_fixed(state, run, limit, reads_images, channel_plain_text);
    let memory = estimate_memory(state, run, &memories);
    let actions = estimate_actions(run, step, reads_images);
    let estimates = ContextEstimates {
        fixed,
        memory,
        conversation,
        actions,
    };
    let [fixed, memory, conversation, actions] = balance_context(used, estimates)?;
    Some(ContextBreakdown {
        step,
        used,
        limit,
        fixed,
        memory,
        conversation,
        actions,
    })
}

/// A placeholder picture whose unknown dimensions charge the loop's fallback
/// picture budget without reading Blob bytes.
fn fallback_picture() -> Picture {
    Picture {
        media_type: "image/jpeg",
        bytes: Arc::from(Vec::<u8>::new()),
        width: 0,
        height: 0,
        display_width: 0,
        display_height: 0,
    }
}

/// The estimated tokens of `count` fallback pictures.
fn fallback_picture_tokens(count: usize) -> u64 {
    if count == 0 {
        return 0;
    }
    let message = LoopMessage::user("")
        .with_pictures((0..count).map(|_| fallback_picture()).collect::<Vec<_>>());
    u64::from(neha_loop::estimate_tokens(&[message], &[]))
}

/// Estimates the fixed system prompt and offered tool schemas, without the
/// memory block (memory is estimated separately).
fn estimate_fixed(
    state: StateRef<'_>,
    run: &RunView,
    limit: u32,
    reads_images: bool,
    channel_plain_text: bool,
) -> u64 {
    let bot_name = state
        .read()
        .ok()
        .and_then(|state| state.bots.get(&run.bot).map(|bot| bot.name.clone()))
        .unwrap_or_default();
    let (mut tools, skills) = run_tools_and_skills_with_budget_for_run_view(
        state,
        run.bot,
        run.acting,
        false,
        false,
        super::ScreenOffer::NONE,
        Some(run),
        Some(run.chat),
        None,
        limit,
    );
    if let Ok(guard) = state.read() {
        apply_run_tool_policy(&guard, run, run.bot, run.acting, Some(run.chat), &mut tools);
    }
    if channel_plain_text {
        retain_channel_plain_text_tools(&mut tools);
    }
    let offers_task_status = tools
        .iter()
        .any(|tool| tool.name == neha_loop::tools::PRESENT_TASK_STATUS);
    let system = prompt_for_with_previews_and_memories_and_locale_and_capabilities_for_run_view(
        state,
        &bot_name,
        run.bot,
        run.chat,
        Some(run),
        run.acting,
        &skills,
        "",
        &[],
        None,
        &[],
        run.locale.as_deref(),
        PromptCapabilities {
            reads_images,
            channel_plain_text,
            offers_task_status,
            ..Default::default()
        },
    );
    u64::from(neha_loop::estimate_tokens_with_system(
        Some(&LoopMessage::system(system)),
        &[],
        &tools,
    ))
}

/// Estimates the memory block separately from the fixed system prompt.
fn estimate_memory(state: StateRef<'_>, run: &RunView, memories: &[MemoryView]) -> u64 {
    let prompt = memory_prompt_for_entries(state, run.bot, run.chat, run.acting, memories);
    if prompt.is_empty() {
        return 0;
    }
    let text = if run.subagent.is_some() {
        prompt.text_for(false)
    } else {
        prompt.text()
    };
    if text.is_empty() {
        return 0;
    }
    u64::from(neha_loop::estimate_tokens_with_system(
        Some(&LoopMessage::system(text)),
        &[],
        &[],
    ))
}

/// Estimates the conversation history and current-turn attachment pictures.
async fn main_conversation_tokens(
    store: &ProjectedStore,
    state: StateRef<'_>,
    run: &RunView,
    reads_images: bool,
    hosted_computer_availability: HostedComputerAvailability,
) -> Option<u64> {
    let request = {
        let guard = state.read().ok()?;
        HistoryRequest::for_run(run, &guard)
    };
    // The `compactions` table keeps only the latest boundary per
    // `(chat, thread_key, bot)`. Once that boundary reaches the Run's cutoff,
    // the history read would see no usable compaction and scan the whole
    // uncompacted span, so fail closed before the SQL read.
    let latest = store
        .reader()
        .compaction(run.chat, request.thread.filter(|_| request.group), run.bot)
        .await
        .ok()?;
    if latest.is_some_and(|compaction| compaction.up_to_seq >= request.cutoff) {
        return None;
    }
    let snapshot = store.reader().history_snapshot(request).await.ok()?;
    let mut history = {
        let guard = state.read().ok()?;
        history_messages_from_snapshot(&snapshot, &guard, Some(run.message), &HashMap::new())
    };
    append_hosted_computer_availability(&mut history, hosted_computer_availability);
    let traces = super::prompt::load_prior_tool_traces(store.backend(), &snapshot).await;
    if !traces.is_empty() {
        let guard = state.read().ok()?;
        // Estimation has no live catalog; an unavailable placeholder keeps the
        // same bounded shape as a model-side MCP tool name.
        history = conversation_history_with_prior_traces(
            &snapshot,
            run,
            history,
            &traces,
            &guard,
            &McpCatalog::default(),
        );
    }
    let tokens = u64::from(neha_loop::estimate_tokens(&history, &[]));
    let pictures = if reads_images {
        current_turn_picture_count(&snapshot, run)
    } else {
        0
    };
    Some(tokens.saturating_add(fallback_picture_tokens(pictures)))
}

/// Projects the prior tool traces onto a history copy for context estimation,
/// matching the real prompt's cursor alignment and insertion targets.
fn conversation_history_with_prior_traces(
    snapshot: &HistorySnapshot,
    run: &RunView,
    mut history: Vec<LoopMessage>,
    traces: &[PriorRunToolTrace],
    state: &State,
    mcp: &McpCatalog,
) -> Vec<LoopMessage> {
    if traces.is_empty() {
        return history;
    }
    let cursors = history_cursors_from_snapshot(snapshot, Some(run.message));
    let has_summary =
        history_memory_window(snapshot, Some(run.message)).is_some_and(|window| window.has_summary);
    let _ = insert_prior_tool_traces(
        &mut history,
        &cursors,
        has_summary,
        snapshot,
        traces,
        state,
        mcp,
    );
    history
}

/// Counts the vision attachments the current turn injects, capped by the
/// loop's per-turn picture allowance.
fn current_turn_picture_count(snapshot: &HistorySnapshot, run: &RunView) -> usize {
    let thread = snapshot
        .message(run.message)
        .and_then(|message| message.thread_id);
    let compaction_up_to = snapshot
        .compactions
        .iter()
        .find(|view| {
            view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < snapshot.cutoff
        })
        .map_or(Seq::ZERO, |view| view.up_to_seq);
    let mut ids = Vec::new();
    if let Some(message) = snapshot.message(run.message)
        && message.seq > compaction_up_to
        && (matches!(message.author, neha::record::Author::User(_))
            || (snapshot.group && message.thread_id == Some(message.id)))
    {
        ids.push(message.id);
    }
    for id in &snapshot.consumed_messages {
        if let Some(message) = snapshot.message(*id)
            && matches!(message.author, neha::record::Author::User(_))
        {
            ids.push(*id);
        }
    }
    ids.sort_by_key(|id| snapshot.message(*id).map(|message| message.seq));
    ids.dedup();
    let mut count = 0usize;
    for id in ids {
        let Some(message) = snapshot.message(id) else {
            continue;
        };
        for file in snapshot.file_views(message) {
            if is_vision_image(&file.media_type) && count < MAX_TURN_PICTURES {
                count += 1;
            }
        }
    }
    count
}

/// Estimates a Subagent Run's conversation from its delegated input and the
/// replies recorded before the measured Step.
///
/// The measured Step's input does not include its own reply or the final
/// `run.result` output, so both stay out of the conversation estimate.
async fn subagent_conversation_tokens(
    store: &ProjectedStore,
    state: StateRef<'_>,
    run: &RunView,
    last_usage_step: u32,
) -> Option<u64> {
    let mut request = {
        let guard = state.read().ok()?;
        HistoryRequest::for_run(run, &guard)
    };
    // A Subagent never reads its parent Chat's history: it only needs the
    // current Run's anchor Message point-read plus its own earlier Runs.
    // Setting `after` to the cutoff makes the range scan empty and immune to
    // the parent Chat's latest compaction.
    request.after = request.cutoff;
    request.message_ids.clear();
    request.run_ids.clear();
    let snapshot = store.reader().history_snapshot(request).await.ok()?;
    let replies = state
        .read()
        .map(|guard| guard.run_replies(run.id).to_vec())
        .unwrap_or_default();
    Some(subagent_conversation_tokens_from_snapshot(
        &snapshot,
        run,
        &replies,
        last_usage_step,
    ))
}

/// Estimates a Subagent's conversation from its snapshot and still-resident
/// replies recorded before the measured Step.
fn subagent_conversation_tokens_from_snapshot(
    snapshot: &HistorySnapshot,
    run: &RunView,
    replies: &[neha::record::RunReply],
    last_usage_step: u32,
) -> u64 {
    let mut messages = subagent_history_from_snapshot(snapshot, run);
    for reply in replies {
        if reply.step >= last_usage_step {
            continue;
        }
        if let Some(content) = reply
            .content
            .as_deref()
            .filter(|content| !content.trim().is_empty())
        {
            messages.push(LoopMessage::assistant(content));
        }
    }
    u64::from(neha_loop::estimate_tokens(&messages, &[]))
}

/// Estimates earlier tool calls and their results. Only actions from Steps
/// before the measured Step are in that Step's request: an action the
/// measured Step just requested has not returned to the Model yet.
fn estimate_actions(run: &RunView, last_usage_step: u32, reads_images: bool) -> u64 {
    let mut messages = Vec::new();
    for action in &run.actions {
        if action.step >= last_usage_step {
            continue;
        }
        let call_id = action.id.to_string();
        let arguments = serde_json::to_string(&action.arguments).unwrap_or_default();
        messages.push(LoopMessage::assistant_with_calls(
            None,
            vec![ToolCall {
                id: call_id.clone(),
                name: action.tool.clone(),
                arguments,
            }],
        ));
        messages.push(LoopMessage::tool_result_with_picture(
            call_id,
            super::recovery::action_result_text(action),
            if reads_images {
                action.image.as_ref().map(|_| fallback_picture())
            } else {
                None
            },
        ));
    }
    u64::from(neha_loop::estimate_tokens(&messages, &[]))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use neha::id::Id;
    use neha::record::{ActionStatus, RunOrigin, RunStatus};
    use neha::seq::Seq;
    use neha::surface::ThinkingLevel;
    use neha::usage::Usage;
    use neha_record::state::{ActionView, BotView, MessageView, ProviderView, StepView};
    use serde_json::json;

    fn run_view() -> RunView {
        RunView {
            queued_at: None,
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: true,
            origin: RunOrigin::User,
            origin_attended: false,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: Id::new(),
            thread_id: None,
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(2).unwrap()),
            started_at: Some(neha::time::Timestamp::UNIX_EPOCH),
            finished_at: None,
            status: RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            allow_silent: false,
            locale: None,
        }
    }

    fn usage(uncached: u64, cache_read: u64, cache_write: u64) -> Usage {
        Usage {
            uncached_input: uncached,
            cache_read,
            cache_write,
            output: 999,
            reasoning: 999,
            web_search_requests: 0,
        }
    }

    fn metadata(run: Id, model_name: &str) -> StoredRunMetadata {
        StoredRunMetadata {
            run,
            model_name: model_name.to_owned(),
            thinking_level: Some(ThinkingLevel::Off),
            has_reasoning: false,
        }
    }

    fn provider(id: Id, owner: Option<Id>, scope: ProviderScope) -> ProviderView {
        serde_json::from_value(json!({
            "id": id,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "enabled": true,
            "owner": owner,
            "scope": scope,
        }))
        .expect("a Provider view")
    }

    fn model(
        id: Id,
        provider: Id,
        name: &str,
        context_limit: u32,
        scope: ProviderScope,
    ) -> ModelView {
        model_with_reads_images(id, provider, name, context_limit, scope, false)
    }

    fn model_with_reads_images(
        id: Id,
        provider: Id,
        name: &str,
        context_limit: u32,
        scope: ProviderScope,
        reads_images: bool,
    ) -> ModelView {
        serde_json::from_value(json!({
            "id": id,
            "provider": provider,
            "name": name,
            "context_limit": context_limit,
            "max_output": 100,
            "reads_images": reads_images,
            "thinks": false,
            "tools": true,
            "scope": scope,
            "is_default": false,
        }))
        .expect("a Model view")
    }

    fn bot(id: Id, owner: Id, model: Option<Id>) -> BotView {
        BotView {
            id,
            owner,
            model,
            ..serde_json::from_value(json!({
                "id": id,
                "owner": owner,
                "name": "Scout",
                "computer": Id::new(),
                "chat": Id::new(),
            }))
            .expect("a Bot view")
        }
    }

    fn action(step: u32, tool: &str, output: &str) -> ActionView {
        ActionView {
            id: Id::new(),
            step,
            tool: tool.to_owned(),
            arguments: json!({"command": "echo hi"}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: output.to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        }
    }

    fn action_with_image(step: u32, tool: &str, output: &str, image: Option<&str>) -> ActionView {
        let mut view = action(step, tool, output);
        view.image = image.map(str::to_owned);
        view
    }

    #[test]
    fn balancing_preserves_the_measured_total_and_zero_parts() {
        let estimates = ContextEstimates {
            fixed: 1,
            memory: 0,
            conversation: 2,
            actions: 1,
        };
        let [fixed, memory, conversation, actions] = balance_context(100, estimates).unwrap();
        assert_eq!([fixed, memory, conversation, actions], [25, 0, 50, 25]);
        assert_eq!(fixed + memory + conversation + actions, 100);

        let single = ContextEstimates {
            fixed: 0,
            memory: 0,
            conversation: 7,
            actions: 0,
        };
        assert_eq!(balance_context(42, single), Some([0, 0, 42, 0]));

        // Small totals exercise the largest-remainder pass: 1 split across
        // three equal parts goes to the first part in fixed order.
        let equal = ContextEstimates {
            fixed: 1,
            memory: 1,
            conversation: 1,
            actions: 0,
        };
        assert_eq!(balance_context(1, equal), Some([1, 0, 0, 0]));
        assert_eq!(balance_context(2, equal), Some([1, 1, 0, 0]));
    }

    #[test]
    fn balancing_is_deterministic_and_never_overflows() {
        let estimates = ContextEstimates {
            fixed: u64::MAX,
            memory: u64::MAX,
            conversation: u64::MAX,
            actions: u64::MAX,
        };
        let parts = balance_context(u64::MAX, estimates).unwrap();
        assert_eq!(parts.into_iter().fold(0u64, u64::saturating_add), u64::MAX);

        let mixed = ContextEstimates {
            fixed: 1,
            memory: 2,
            conversation: 3,
            actions: 4,
        };
        let parts = balance_context(u64::MAX, mixed).unwrap();
        assert_eq!(parts.into_iter().fold(0u64, u64::saturating_add), u64::MAX);
        assert_eq!(balance_context(0, mixed), None);
        assert_eq!(
            balance_context(
                10,
                ContextEstimates {
                    fixed: 0,
                    memory: 0,
                    conversation: 0,
                    actions: 0,
                }
            ),
            None
        );
    }

    #[test]
    fn the_last_usage_step_is_not_the_whole_run_total() {
        let mut run = run_view();
        run.usage = Some(usage(99_000, 0, 0));
        run.steps = vec![
            StepView {
                index: 3,
                usage: Some(Usage {
                    uncached_input: 0,
                    cache_read: 0,
                    cache_write: 0,
                    output: 50,
                    reasoning: 25,
                    web_search_requests: 0,
                }),
                tool_calls: 0,
                web_activities: Vec::new(),
                skipped: Vec::new(),
            },
            StepView {
                index: 1,
                usage: Some(usage(100, 20, 5)),
                tool_calls: 0,
                web_activities: Vec::new(),
                skipped: Vec::new(),
            },
            StepView {
                index: 2,
                usage: Some(usage(1_000, 200, 30)),
                tool_calls: 0,
                web_activities: Vec::new(),
                skipped: Vec::new(),
            },
        ];
        assert_eq!(last_usage_step(&run), Some((2, 1_230)));

        run.steps.clear();
        assert_eq!(last_usage_step(&run), None);
    }

    #[test]
    fn actions_before_the_measured_step_are_counted_and_its_own_are_not() {
        let mut run = run_view();
        run.actions = vec![
            action(1, "shell", "first result"),
            action(2, "shell", "second result"),
            action(3, "shell", "the measured step's own call"),
        ];
        let before_third = estimate_actions(&run, 3, true);
        let before_second = estimate_actions(&run, 2, true);
        assert!(before_third > before_second);
        assert_eq!(before_second, estimate_actions(&run, 2, true));
        let only_measured = {
            let mut run = run.clone();
            run.actions.retain(|action| action.step == 3);
            estimate_actions(&run, 3, true)
        };
        assert_eq!(only_measured, 0);

        let mut pictured = run_view();
        pictured.actions = vec![action_with_image(1, "screenshot", "screen", Some("sha"))];
        assert!(
            estimate_actions(&pictured, 2, true) > estimate_actions(&pictured, 2, false),
            "a vision Model pays for the action picture"
        );
        let mut plain_actions = run_view();
        plain_actions.actions = vec![action(1, "shell", "first result")];
        assert_eq!(
            estimate_actions(&plain_actions, 2, true),
            estimate_actions(&plain_actions, 2, false),
            "a text-only action result has no picture to gate"
        );
    }

    fn reply(run: Id, step: u32, content: &str) -> neha::record::RunReply {
        serde_json::from_value(json!({
            "run": run,
            "step": step,
            "content": content,
            "calls": [],
        }))
        .expect("a RunReply")
    }

    fn message_view(
        id: Id,
        chat: Id,
        author: neha::record::Author,
        text: &str,
        seq: i64,
    ) -> MessageView {
        MessageView {
            id,
            chat,
            author,
            acting: None,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            task_status: None,
            app_context: Vec::new(),
            at: neha::time::Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(seq).expect("a positive sequence"),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: Some(false),
            compacted_summary: None,
            run_summary: None,
            automation: None,
            source_channel: None,
        }
    }

    fn subagent_snapshot(
        current: &RunView,
        prior: Vec<RunView>,
        messages: Vec<MessageView>,
    ) -> HistorySnapshot {
        let mut runs = HashMap::new();
        for run in prior.into_iter().chain(std::iter::once(current.clone())) {
            runs.insert(run.id, run);
        }
        HistorySnapshot {
            run: current.id,
            chat: current.chat,
            group: false,
            bot: current.bot,
            acting: current.acting,
            cutoff: current.started.unwrap_or(current.seq),
            messages,
            files: HashMap::new(),
            compactions: Vec::new(),
            runs,
            consumed_messages: Vec::new(),
        }
    }

    #[test]
    fn a_subagent_conversation_counts_prior_rounds_the_anchor_and_prior_replies() {
        let mut run = run_view();
        run.seq = Seq::from_i64(10).unwrap();
        run.started = Some(Seq::from_i64(11).unwrap());
        run.subagent = Some(Id::new());
        run.input = Some("Find the receipt".to_owned());
        let anchor = message_view(
            run.message,
            run.chat,
            neha::record::Author::User(run.acting),
            "The user asked about the quarterly receipt.",
            1,
        );
        let snapshot = subagent_snapshot(&run, Vec::new(), vec![anchor]);
        let input_only = subagent_conversation_tokens_from_snapshot(&snapshot, &run, &[], 1);
        let no_anchor = subagent_snapshot(&run, Vec::new(), Vec::new());
        assert!(
            input_only > subagent_conversation_tokens_from_snapshot(&no_anchor, &run, &[], 1),
            "the first turn carries the User's anchor Message"
        );

        // The final result is output, never input to the measured Step.
        let mut with_result = run.clone();
        with_result.result = Some("very long final report ".repeat(500));
        assert_eq!(
            subagent_conversation_tokens_from_snapshot(&snapshot, &with_result, &[], 1),
            input_only
        );

        // A reply recorded for the measured Step itself is its output.
        let same_step = [reply(run.id, 1, &"step one output ".repeat(200))];
        assert_eq!(
            subagent_conversation_tokens_from_snapshot(&snapshot, &with_result, &same_step, 1),
            input_only
        );

        // An earlier Step's reply is input to the measured Step.
        let prior_reply = [reply(run.id, 1, "earlier answer")];
        assert!(
            subagent_conversation_tokens_from_snapshot(&snapshot, &run, &prior_reply, 2)
                > input_only,
            "a prior Step's reply belongs to the next Step's input"
        );

        // An earlier Subagent Run contributes its own input and final result.
        let mut prior_run = run.clone();
        prior_run.id = Id::new();
        prior_run.seq = Seq::from_i64(2).unwrap();
        prior_run.started = Some(Seq::from_i64(3).unwrap());
        prior_run.input = Some("First research task".to_owned());
        prior_run.result = Some("First answer ".repeat(100));
        let continued = subagent_snapshot(&run, vec![prior_run], Vec::new());
        assert!(
            subagent_conversation_tokens_from_snapshot(&continued, &run, &[], 1) > input_only,
            "an earlier Subagent round belongs to the continuation"
        );
    }

    #[test]
    fn a_subagent_tool_offer_excludes_schedule_wake_and_interactive_tools() {
        assert!(!neha_loop::tools::offered_to_subagent(
            neha_loop::tools::SCHEDULE_WAKE
        ));
        assert!(!neha_loop::tools::offered_to_subagent(
            neha_loop::tools::ASK_USER
        ));
        assert!(!neha_loop::tools::offered_to_subagent(
            neha_loop::tools::HANDOFF_TO_BOT
        ));
        assert!(neha_loop::tools::offered_to_subagent(
            neha_loop::tools::SHELL
        ));
    }

    #[test]
    fn limit_resolution_prefers_the_bound_model_then_requires_agreement() {
        let mut run = run_view();
        run.acting = Id::new();
        let provider_id = Id::new();
        let bound_id = Id::new();
        let mut state = State::default();
        state.providers.insert(
            provider_id,
            provider(provider_id, None, ProviderScope::Space),
        );
        let bound = model(
            bound_id,
            provider_id,
            "same-name",
            128_000,
            ProviderScope::Space,
        );
        state.models.insert(bound_id, bound);
        let other_id = Id::new();
        state.models.insert(
            other_id,
            model(
                other_id,
                provider_id,
                "same-name",
                200_000,
                ProviderScope::Space,
            ),
        );
        let mut bot = bot(run.bot, run.acting, Some(bound_id));
        bot.id = run.bot;
        state.bots.insert(run.bot, bot);

        // The Bot's bound Model wins even though another same-name Model has
        // a different limit.
        assert_eq!(
            resolve_context_limit(&state, &run, Some(&metadata(run.id, "same-name")), &[]),
            Some(128_000)
        );

        // Without a binding the same-name conflict is ambiguous and fails closed.
        let mut unbound = state.clone();
        unbound.bots.get_mut(&run.bot).unwrap().model = None;
        assert_eq!(
            resolve_context_limit(&unbound, &run, Some(&metadata(run.id, "same-name")), &[]),
            None
        );

        // A unique Space limit resolves when only one same-name Model exists.
        let mut unique = unbound.clone();
        unique.models.remove(&other_id);
        assert_eq!(
            resolve_context_limit(&unique, &run, Some(&metadata(run.id, "same-name")), &[]),
            Some(128_000)
        );

        // Missing metadata, unknown name, and zero limits fail closed.
        assert_eq!(resolve_context_limit(&unique, &run, None, &[]), None);
        assert_eq!(
            resolve_context_limit(&unique, &run, Some(&metadata(run.id, "missing")), &[]),
            None
        );
        let zero_id = Id::new();
        let mut zero = unique.clone();
        zero.models.remove(&bound_id);
        zero.models.insert(
            zero_id,
            model(zero_id, provider_id, "same-name", 0, ProviderScope::Space),
        );
        assert_eq!(
            resolve_context_limit(&zero, &run, Some(&metadata(run.id, "same-name")), &[]),
            None
        );
    }

    #[test]
    fn limit_resolution_uses_deployment_and_never_leaks_another_users_personal_model() {
        let mut run = run_view();
        run.acting = Id::new();
        let other = Id::new();
        let other_provider = Id::new();
        let personal_model = Id::new();
        let mut state = State::default();
        state.providers.insert(
            other_provider,
            provider(other_provider, Some(other), ProviderScope::Personal),
        );
        state.models.insert(
            personal_model,
            model(
                personal_model,
                other_provider,
                "shared-name",
                64_000,
                ProviderScope::Personal,
            ),
        );
        let meta = metadata(run.id, "shared-name");
        assert_eq!(resolve_context_limit(&state, &run, Some(&meta), &[]), None);

        // The acting User's own Personal Model is visible.
        let own_provider = Id::new();
        let own_model = Id::new();
        state.providers.insert(
            own_provider,
            provider(own_provider, Some(run.acting), ProviderScope::Personal),
        );
        state.models.insert(
            own_model,
            model(
                own_model,
                own_provider,
                "shared-name",
                64_000,
                ProviderScope::Personal,
            ),
        );
        assert_eq!(
            resolve_context_limit(&state, &run, Some(&meta), &[]),
            Some(64_000)
        );

        // Deployment catalog Models resolve too.
        let dep_provider = Id::new();
        let dep_model = Id::new();
        let deployment = vec![model(
            dep_model,
            dep_provider,
            "deployment-only",
            256_000,
            ProviderScope::Deployment,
        )];
        assert_eq!(
            resolve_context_limit(
                &state,
                &run,
                Some(&metadata(run.id, "deployment-only")),
                &deployment,
            ),
            Some(256_000)
        );

        // A different Deployment limit for the same name is ambiguous.
        let second = model(
            Id::new(),
            dep_provider,
            "shared-name",
            256_000,
            ProviderScope::Deployment,
        );
        assert_eq!(
            resolve_context_limit(&state, &run, Some(&meta), &[second]),
            None
        );
    }

    #[test]
    fn model_context_keeps_the_limit_and_requires_all_matches_for_vision() {
        let mut run = run_view();
        run.acting = Id::new();
        let provider_id = Id::new();
        let mut state = State::default();
        state.providers.insert(
            provider_id,
            provider(provider_id, None, ProviderScope::Space),
        );
        let text_id = Id::new();
        state.models.insert(
            text_id,
            model_with_reads_images(
                text_id,
                provider_id,
                "same-name",
                128_000,
                ProviderScope::Space,
                false,
            ),
        );
        let meta = metadata(run.id, "same-name");
        assert_eq!(
            resolve_model_context(&state, &run, Some(&meta), &[]),
            Some((128_000, false))
        );
        assert_eq!(
            resolve_context_limit(&state, &run, Some(&meta), &[]),
            Some(128_000)
        );

        let vision_id = Id::new();
        state.models.insert(
            vision_id,
            model_with_reads_images(
                vision_id,
                provider_id,
                "same-name",
                128_000,
                ProviderScope::Space,
                true,
            ),
        );
        assert_eq!(
            resolve_model_context(&state, &run, Some(&meta), &[]),
            Some((128_000, false)),
            "mixed vision support keeps the limit but disables picture tokens"
        );
        assert_eq!(
            resolve_context_limit(&state, &run, Some(&meta), &[]),
            Some(128_000)
        );

        state.models.remove(&text_id);
        assert_eq!(
            resolve_model_context(&state, &run, Some(&meta), &[]),
            Some((128_000, true))
        );

        // The bound Model keeps its own vision support even when another
        // same-name Model differs.
        state.models.insert(
            text_id,
            model_with_reads_images(
                text_id,
                provider_id,
                "same-name",
                128_000,
                ProviderScope::Space,
                false,
            ),
        );
        let mut bound = bot(run.bot, run.acting, Some(vision_id));
        bound.id = run.bot;
        state.bots.insert(run.bot, bound);
        assert_eq!(
            resolve_model_context(&state, &run, Some(&meta), &[]),
            Some((128_000, true))
        );
    }

    #[test]
    fn conversation_estimate_includes_replayed_prior_tool_traces() {
        let mut run = run_view();
        run.seq = Seq::from_i64(4).unwrap();
        run.started = Some(Seq::from_i64(4).unwrap());
        let (first_message, current_message, reply, action_id) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        run.message = current_message;
        let mut prior = run.clone();
        prior.id = Id::new();
        prior.seq = Seq::from_i64(2).unwrap();
        prior.usage_seq = Seq::from_i64(3).unwrap();
        prior.reply = Some(reply);
        prior.status = RunStatus::Succeeded;
        prior.actions = vec![action(1, "read_file", &"trace output ".repeat(80))];
        prior.actions[0].id = action_id;
        let messages = vec![
            message_view(
                first_message,
                run.chat,
                neha::record::Author::User(run.acting),
                "first",
                1,
            ),
            message_view(
                current_message,
                run.chat,
                neha::record::Author::User(run.acting),
                "next",
                3,
            ),
        ];
        let snapshot = subagent_snapshot(&run, vec![prior.clone()], messages);
        let history = vec![LoopMessage::user("first"), LoopMessage::user("next")];
        let traces = [PriorRunToolTrace { run: prior }];
        let state = State::default();
        let mcp = crate::run::McpCatalog::default();
        let projected = conversation_history_with_prior_traces(
            &snapshot,
            &run,
            history.clone(),
            &traces,
            &state,
            &mcp,
        );
        assert!(projected.len() > history.len());
        assert!(
            neha_loop::estimate_tokens(&projected, &[]) > neha_loop::estimate_tokens(&history, &[])
        );
        assert_eq!(
            conversation_history_with_prior_traces(
                &snapshot,
                &run,
                history.clone(),
                &[],
                &state,
                &mcp,
            ),
            history
        );
    }
}
