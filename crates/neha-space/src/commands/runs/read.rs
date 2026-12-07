//! Paginated, read-only views of a Run's recorded work.

use std::collections::BTreeSet;

use neha::id::Id;
use neha::seq::Seq;
use neha::surface::{
    ActionDetail, RunItemDetail, RunItemDetailResult, RunItemTarget, RunList, RunListItem,
    RunListResult, RunSummary, RunTrace, RunTraceResult, StepReasoningDetail, TraceAction,
    TraceDirection, TraceReasoning, TraceStep, TraceText,
};
use neha_loop::tools;
use serde_json::Value;

use crate::commands::ensure_result_size;
use crate::identity::Account;
use crate::server::ApiError;
use crate::state::{ActionView, MessageView, RunStatus, RunView, State};

use super::{CommandContext, Outcome, json_error, read};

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

/// Lists the Runs the caller acts for, newest first.
pub(in crate::commands) fn run_list(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: RunList,
) -> Result<Outcome, ApiError> {
    let outcome = read(context.state, |state| {
        let result = list(state, account.id, arguments)?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run list exceeds one frame")?;
    Ok(outcome)
}

/// Reads one page of a Run's steps and external tool calls.
pub(in crate::commands) fn run_trace(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: RunTrace,
) -> Result<Outcome, ApiError> {
    let outcome = read(context.state, |state| {
        let result = trace(state, account.id, arguments)?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run trace exceeds one frame")?;
    Ok(outcome)
}

/// Reads one action in full, or one step's reasoning placeholder.
pub(in crate::commands) fn run_item_detail(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: RunItemDetail,
) -> Result<Outcome, ApiError> {
    let outcome = read(context.state, |state| {
        let result = item_detail(state, account.id, arguments)?;
        serde_json::to_value(result).map_err(json_error)
    })?;
    ensure_result_size(&outcome.result, "a run item exceeds one frame")?;
    Ok(outcome)
}

/// Adds the optional Run entry to Bot replies the caller may inspect.
pub(in crate::commands) fn fill_run_summaries(
    state: &State,
    account: Id,
    messages: &mut [MessageView],
) {
    for message in messages {
        message.run_summary = None;
        if !matches!(message.author, neha::record::Author::Bot(_)) {
            continue;
        }
        let Some(run) = message.run.and_then(|run| state.runs.get(&run)) else {
            continue;
        };
        if run.acting != account || !conversation_readable(state, run.chat, account) {
            continue;
        }
        let action_count = action_count(run);
        let has_reasoning = has_reasoning(run);
        message.run_summary = Some(RunSummary {
            run: run.id,
            action_count,
            has_reasoning,
            has_details: action_count > 0 || has_reasoning,
        });
    }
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

fn conversation_readable(state: &State, conversation: Id, account: Id) -> bool {
    state.owned_chat(conversation, account).is_some()
        || state.reads_group(conversation, account).is_some()
}

fn readable_run(state: &State, account: Id, run: Id) -> Result<&RunView, ApiError> {
    let refused = || ApiError::not_found("no such run");
    let run = state.runs.get(&run).ok_or_else(refused)?;
    if run.acting != account || !conversation_readable(state, run.chat, account) {
        return Err(refused());
    }
    Ok(run)
}

fn visible(action: &ActionView) -> bool {
    tools::is_computer(&action.tool)
        || action.tool == tools::RUN_SKILL_SCRIPT
        || action.server.is_some()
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

fn run_list_item(run: &RunView) -> RunListItem {
    let duration_ms = run
        .started_at
        .zip(run.finished_at)
        .and_then(|(started, finished)| {
            let elapsed = finished
                .as_microseconds()
                .checked_sub(started.as_microseconds())?;
            u64::try_from(elapsed / 1000).ok()
        });
    let usage = run.usage.unwrap_or_default();
    let action_count = action_count(run);
    let has_reasoning = has_reasoning(run);
    RunListItem {
        run: run.id,
        chat: run.chat,
        bot: run.bot,
        message: run.message,
        reply: run.reply,
        origin: run.origin,
        status: run.status,
        started_at: run.started_at,
        finished_at: run.finished_at,
        duration_ms,
        model: None,
        thinking: None,
        action_count,
        has_reasoning,
        has_details: action_count > 0 || has_reasoning,
        total_tokens: usage.budgeted(),
        error: run.error.as_deref().map(|error| clipped(error, 200)),
    }
}

fn list(state: &State, account: Id, arguments: RunList) -> Result<RunListResult, ApiError> {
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
    let limit = page_limit(arguments.limit, MAX_LIST_PAGE)?;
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
    let mut runs = state
        .runs
        .values()
        .filter(|run| {
            run.acting == account
                && conversation_readable(state, run.chat, account)
                && run.subagent.is_none()
                && arguments.bot.is_none_or(|bot| run.bot == bot)
                && arguments.chat.is_none_or(|chat| run.chat == chat)
                && arguments.thread.is_none_or(|thread| {
                    state
                        .messages
                        .iter()
                        .find(|message| message.id == run.message)
                        .is_some_and(|message| message.thread_id == Some(thread))
                })
        })
        .collect::<Vec<_>>();
    if arguments.thread.is_some() && runs.is_empty() {
        return Err(ApiError::not_found("no such Thread"));
    }
    if let Some(before) = arguments.before_seq {
        runs.retain(|run| cursor(run) < before);
    }
    runs.sort_by_key(|run| std::cmp::Reverse(cursor(run)));
    let has_more = runs.len() > limit;
    runs.truncate(limit);
    let next_cursor = (has_more && !runs.is_empty()).then(|| cursor(runs[runs.len() - 1]));
    Ok(RunListResult {
        runs: runs.into_iter().map(run_list_item).collect(),
        next_cursor,
    })
}

fn trace(state: &State, account: Id, arguments: RunTrace) -> Result<RunTraceResult, ApiError> {
    let limit = page_limit(arguments.limit, MAX_TRACE_PAGE)?;
    let direction = arguments.direction.unwrap_or(TraceDirection::Forward);
    let run = readable_run(state, account, arguments.run)?;
    let all_steps = run
        .steps
        .iter()
        .map(|step| step.index)
        .chain(run.actions.iter().map(|action| action.step))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let step_count = all_steps.len();
    let (start, end) = page_bounds(&all_steps, limit, arguments.step_cursor, Some(direction));
    let header = run_list_item(run);
    let mut subagents = state
        .runs
        .values()
        .filter(|child| {
            run.subagent.is_none()
                && child.subagent_parent == Some(run.id)
                && child.acting == account
                && conversation_readable(state, child.chat, account)
        })
        .collect::<Vec<_>>();
    subagents.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| right.seq.cmp(&left.seq))
    });
    subagents.truncate(MAX_SUBAGENTS);
    let subagents = subagents.into_iter().map(run_list_item).collect::<Vec<_>>();

    // A page must stay well inside one frame even when every field needs JSON
    // escaping. Build with a call cap, then measure the serialized page and
    // halve the cap until it fits.
    let mut cap = MAX_TRACE_ACTIONS;
    loop {
        let (built, next_action_cursor) = build_steps(
            state,
            run,
            TracePage {
                steps: &all_steps[start..end],
                direction,
                step_cursor: arguments.step_cursor,
                action_cursor: arguments.action_cursor,
                include_internal: arguments.include_internal,
                cap,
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
            run: header.clone(),
            position: (run.status == RunStatus::Queued).then(|| {
                let ahead = state
                    .active_runs(run.bot)
                    .into_iter()
                    .filter(|other| other.seq < run.seq)
                    .count();
                u32::try_from(ahead + 1).unwrap_or(u32::MAX)
            }),
            approval: run.approval,
            question: run.question,
            cwd: run.cwd.clone(),
            steps: built.iter().map(|step| step.trace.clone()).collect(),
            has_earlier,
            has_later,
            next_action_cursor,
            subagents: subagents.clone(),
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
                reasoning: plan
                    .usage
                    .filter(|usage| usage.reasoning > 0)
                    .map(|_| TraceReasoning {
                        provided: false,
                        redacted: false,
                        preview: None,
                        text: None,
                        inlined: false,
                        bytes: 0,
                        omitted_bytes: 0,
                    }),
                actions,
            },
            start: plan.start,
            total: plan.filtered.len(),
        });
    }
    Ok((result, next_action_cursor))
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
        tool: action.tool.clone(),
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
    state: &State,
    account: Id,
    arguments: RunItemDetail,
) -> Result<RunItemDetailResult, ApiError> {
    let run = readable_run(state, account, arguments.run)?;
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
                    provided: false,
                    redacted: false,
                    text: None,
                    omitted_bytes: 0,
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
        tools::LEFT_CLICK => format!("Click {}", point(arguments)),
        tools::RIGHT_CLICK => format!("Right click {}", point(arguments)),
        tools::DOUBLE_CLICK => format!("Double click {}", point(arguments)),
        tools::TRIPLE_CLICK => format!("Triple click {}", point(arguments)),
        tools::MOUSE_MOVE => format!("Move pointer to {}", point(arguments)),
        tools::LEFT_CLICK_DRAG => format!(
            "Drag ({}, {}) → ({}, {})",
            scalar(arguments.get("from_x")),
            scalar(arguments.get("from_y")),
            scalar(arguments.get("to_x")),
            scalar(arguments.get("to_y")),
        ),
        tools::SCROLL => {
            let delta = scalar(arguments.get("delta"));
            if delta.is_empty() {
                format!("Scroll {}", point(arguments))
            } else {
                format!("Scroll {} · {delta}", point(arguments))
            }
        }
        tools::TYPE => {
            let text = argument(arguments, "text");
            format!(
                "Type: {}",
                clipped(text.lines().next().unwrap_or_default(), 60)
            )
        }
        tools::KEY => format!("Press {}", argument(arguments, "keys")),
        tools::WAIT => {
            let wait = scalar(arguments.get("ms"));
            if wait.is_empty() {
                "Wait".to_owned()
            } else {
                format!("Wait {wait} ms")
            }
        }
        tools::CURSOR_POSITION => "Cursor position".to_owned(),
        tools::LEFT_MOUSE_DOWN => "Press left button".to_owned(),
        tools::LEFT_MOUSE_UP => "Release left button".to_owned(),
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

fn point(arguments: &Value) -> String {
    format!(
        "({}, {})",
        scalar(arguments.get("x")),
        scalar(arguments.get("y"))
    )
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

    use super::{ActionView, State, clipped, one_line, summary, truncate_bytes};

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
    fn a_scroll_summary_names_its_coordinates_and_delta() {
        let state = State::default();
        assert_eq!(
            summary(
                &state,
                &action("scroll", json!({"x": 12, "y": 34, "delta": -3}))
            ),
            "Scroll (12, 34) · -3"
        );
        assert_eq!(
            summary(&state, &action("scroll", json!({"x": 1, "y": 2}))),
            "Scroll (1, 2)"
        );
    }
}
