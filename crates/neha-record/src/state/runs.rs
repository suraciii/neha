//! How Run, Action, and ScreenControl events project a Bot's work.
//!
//! A Run is queued, started, stepped, waited, resumed, and finished here. Its
//! Actions and the screen control that pauses or releases it are part of the
//! same record: the projection keeps the Run's pinned Computer and access,
//! the calls and answers a resume replays, and the Chat or Group view that
//! follows the work.

use neha::record::{
    ActionFinished, ActionStarted, Author, Event, PlanUpdated, RunAccess, RunContext, RunFinished,
    RunPlanned, RunQueued, RunReply, RunResumeReason, RunResumed, RunStarted, RunSteered, RunStep,
    RunWaiting, ScreenControl, ScreenControlAction,
};

use super::waits::{self, ResumeKind, WaitTransition};
use super::*;

/// Projects one `RunQueued` event into its Run and Conversation state.
pub(super) fn apply_queued<S, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunQueued,
) -> Result<(), String>
where
    S: StateAccess,
{
    let acting = event.acting.ok_or("a run names the User it acts for")?;
    if state.bot(&data.bot).is_none() {
        return Err("a queued run must belong to an existing Bot".to_owned());
    }
    if let Some(chat) = state.chat(&data.chat) {
        if chat.bot != data.bot || chat.owner != acting {
            return Err("a queued Chat run acts for its User with its Bot".to_owned());
        }
    } else if !state.can_act_in_conversation(data.chat, data.bot, acting) {
        return Err("a queued Group run needs a member and its Bot Access".to_owned());
    }
    if let Some(message) = optional(cold.message(data.message, data.chat))?
        && let Some(handoff) = &message.handoff
        // A child Run and a delivery Run anchor to the Handoff Message for
        // their Thread, but they are not the Handoff's target: they carry
        // their own command and never join the Handoff chain. A ready-Computer
        // wake for a yielded Handoff Run also carries its own deterministic
        // command (`settles_command == false`, `allow_silent == true`,
        // `input.is_some()`), while still staying bound to the exact same
        // Handoff target Bot, Chat, and acting User.
        && !matches!(
            data.origin,
            neha::record::RunOrigin::Subagent
                | neha::record::RunOrigin::SubagentDelivery
                | neha::record::RunOrigin::ProcessEvent
        )
        && {
            let ready_wake = !data.settles_command && data.allow_silent && data.input.is_some();
            let command_or_run_mismatch =
                !ready_wake && (data.command != handoff.command || !message.runs.contains(&data.run));
            command_or_run_mismatch
                || message.acting != event.acting
                || message.chat != data.chat
                || handoff.path.last() != Some(&data.bot)
        }
    {
        return Err("a handoff Run keeps its Message, target, and command".to_owned());
    }
    if present_run(state, cold, data.run)? {
        return Err("a run is queued once".to_owned());
    }
    let source_message = optional(cold.message(data.message, data.chat))?;
    let thread_id = source_message
        .and_then(|message| message.thread_id)
        .or_else(|| process_wake_thread(&data));
    let attended = !matches!(
        data.origin,
        neha::record::RunOrigin::Automation
            | neha::record::RunOrigin::Subagent
            | neha::record::RunOrigin::SubagentDelivery
            | neha::record::RunOrigin::ProcessEvent
    ) && source_message
        .is_some_and(|message| matches!(message.author, Author::User(_)));
    // The parent Run of a Subagent or a Board Task Delivery is still resident
    // when the child is queued, or was loaded as a terminal Run beside it.
    let parent_run: Option<RunView> = match data.subagent_parent {
        Some(parent) => {
            if let Some(view) = state.run(&parent) {
                Some(view.clone())
            } else {
                match cold.terminal_run(&parent) {
                    Lookup::Loaded(view) => Some(view.clone()),
                    _ => None,
                }
            }
        }
        None => None,
    };
    // Watched origins are captured here so a parent that later leaves Hot
    // state cannot demote its child to unattended work.
    let origin_attended = match data.origin {
        neha::record::RunOrigin::User => attended,
        neha::record::RunOrigin::BoardTask => true,
        neha::record::RunOrigin::Subagent | neha::record::RunOrigin::SubagentDelivery => {
            match &parent_run {
                Some(parent) => match parent.origin {
                    neha::record::RunOrigin::User => state.attended_run_contains(&parent.id),
                    neha::record::RunOrigin::BoardTask => true,
                    neha::record::RunOrigin::Subagent
                    | neha::record::RunOrigin::SubagentDelivery => parent.origin_attended,
                    neha::record::RunOrigin::Automation | neha::record::RunOrigin::ProcessEvent => {
                        false
                    }
                },
                // An ordinary delivery names no parent Run; its anchor Message
                // is the one its parent Run started from, so a User-authored
                // Message still proves the watched conversation unless this
                // delivery carries a Schedule Automation lineage.
                None => {
                    data.origin == neha::record::RunOrigin::SubagentDelivery
                        && data.origin_automation.is_none()
                        && source_message
                            .is_some_and(|message| matches!(message.author, Author::User(_)))
                }
            }
        }
        neha::record::RunOrigin::ProcessEvent => {
            data.origin_automation.is_none()
                && (data.external_taint == Some(false)
                    || parse_process_wake_attended(data.origin, data.input.as_deref()))
        }
        neha::record::RunOrigin::Automation => false,
    };
    // Only a Schedule Automation grants scheduled trust: a Watcher, a quiet
    // check, or a derived child of one never carries it. The value is fixed at
    // enqueue and inherited by the Subagent chain and clean ProcessEvent wakes.
    let is_matching_schedule = |id: &Id| {
        state.automation_item(id).is_some_and(|work| {
            matches!(work.trigger, neha::record::AutomationTrigger::Schedule(_))
                && work.bot == data.bot
                && work.conversation == data.chat
        })
    };
    let origin_automation = match data.origin {
        neha::record::RunOrigin::Automation => (!data.quiet)
            .then_some(data.automation)
            .flatten()
            .filter(is_matching_schedule),
        neha::record::RunOrigin::Subagent | neha::record::RunOrigin::SubagentDelivery => data
            .origin_automation
            .filter(is_matching_schedule)
            .or_else(|| {
                parent_run.as_ref().and_then(|parent| {
                    parent
                        .origin_automation
                        .filter(is_matching_schedule)
                        .or_else(|| {
                            (parent.origin == neha::record::RunOrigin::Automation && !parent.quiet)
                                .then_some(parent.automation)
                                .flatten()
                                .filter(is_matching_schedule)
                        })
                })
            }),
        neha::record::RunOrigin::ProcessEvent => {
            data.origin_automation.filter(is_matching_schedule)
        }
        _ => None,
    };
    // A Board Task created in a Run that read outside the Space's own machines
    // starts its claiming Run tainted, so every review and taint scan sees it
    // from enqueue on. A clean ProcessEvent wake carries `Some(false)` so the
    // external axis distinguishes space-owned wakes from legacy (`None`) and
    // externally tainted (`Some(true)`) wakes.
    let pre_tainted = data.external_taint == Some(true);
    let app_context = source_message.and_then(|message| {
        ((message.run == Some(data.run) || message.runs.contains(&data.run))
            && !message.app_context.is_empty())
        .then(|| (message.seq, message.app_context.clone()))
    });
    state.insert_run(
        data.run,
        RunView {
            id: data.run,
            chat: data.chat,
            bot: data.bot,
            acting,
            command: data.command,
            settles_command: data.settles_command,
            allow_silent: data.allow_silent,
            origin: data.origin,
            origin_attended,
            origin_automation,
            automation: data.automation,
            quiet: data.quiet,
            automation_command: data.automation_command,
            automation_interval: data.automation_interval,
            automation_generation: data.automation_generation,
            automation_scheduled_at: data.automation_scheduled_at,
            automation_manual: data.automation_manual,
            automation_instruction: data.automation_instruction,
            session_time_zone: data.session_time_zone,
            locale: data.locale,
            queued_at: Some(event.at),
            message: data.message,
            thread_id,
            subagent: data.subagent,
            subagent_title: data.subagent_title,
            subagent_parent: data.subagent_parent,
            input: data.input,
            result: None,
            delivered: false,
            tainted: pre_tainted.then_some(true),
            external_taint: data.external_taint,
            seq: event.seq,
            started: None,
            started_at: None,
            finished_at: None,
            status: RunStatus::Queued,
            budget_deadline: None,
            reply: None,
            usage: Some(Usage::default()),
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            cwd_configured: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        },
    );
    if attended {
        state.insert_attended_run(data.run);
    }
    if let Some(context) = app_context {
        state.insert_run_app_context(data.run, context);
    }
    state.begin_run(data.run)?;
    Ok(())
}

/// Parses the Thread id a process wake recorded in its own input marker line.
///
/// Hot state keeps no Message history, so a wake whose anchor Message is cold
/// cannot derive its Thread from [`RunQueued::message`]. The wake writes the
/// Thread into a marker line of its recorded input instead, which replays the
/// same routing after a restart without adding a wire field an older reader
/// would refuse.
#[must_use]
pub fn parse_process_wake_thread(
    origin: neha::record::RunOrigin,
    input: Option<&str>,
) -> Option<Id> {
    if origin != neha::record::RunOrigin::ProcessEvent {
        return None;
    }
    let line = input?.lines().next()?;
    line.strip_prefix("[neha-wake] thread=")?
        .trim()
        .parse()
        .ok()
}

pub(super) fn process_wake_thread(data: &neha::record::RunQueued) -> Option<Id> {
    parse_process_wake_thread(data.origin, data.input.as_deref())
}

/// Parses whether a process wake recorded watched-origin trust in its own
/// input header.
///
/// A solo watched wake may still carry inherited external taint (for
/// anti-exfiltration, Automation gates, and Auto review) without losing
/// `OwnerWatched` trust. Recording `[neha-wake] trust=watched` in the system
/// header after `[background process <session>]` keeps the two axes
/// independent on replay without adding a wire field an older reader would
/// refuse. Only the leading system header lines (at most 3) are inspected,
/// stopping at the first non-header line so untrusted process output under
/// `Last output:` can never spoof it.
#[must_use]
pub fn parse_process_wake_attended(origin: neha::record::RunOrigin, input: Option<&str>) -> bool {
    if origin != neha::record::RunOrigin::ProcessEvent {
        return false;
    }
    let Some(input) = input else {
        return false;
    };
    for line in input.lines().take(3) {
        if line == "[neha-wake] trust=watched" {
            return true;
        }
        if !line.starts_with("[neha-wake] ") && !line.starts_with("[background process ") {
            break;
        }
    }
    false
}

/// Projects one `RunStarted` event into its Run and Conversation state.
pub(super) fn apply_started<S, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunStarted,
) -> Result<(), String>
where
    S: StateAccess,
{
    let acting = event.acting.ok_or("a run names the User it acts for")?;
    let computer = state.bot(&data.bot).map(|bot| bot.computer);
    if run_at(state, cold, data.run)?.is_some() {
        let run = run_mut_at(state, cold, data.run, "a run must have started")?;
        run.status = RunStatus::Running;
        run.started = Some(event.seq);
        run.started_at = Some(event.at);
        run.computer = computer;
        run.budget_deadline = data.budget_deadline;
    } else {
        // A record this version wrote before it queued runs holds only
        // the start event; it still creates the run it started.
        let source_message = optional(cold.message(data.message, data.chat))?;
        let thread_id = source_message.and_then(|message| message.thread_id);
        let attended =
            source_message.is_some_and(|message| matches!(message.author, Author::User(_)));
        let app_context = source_message.and_then(|message| {
            ((message.run == Some(data.run) || message.runs.contains(&data.run))
                && !message.app_context.is_empty())
            .then(|| (message.seq, message.app_context.clone()))
        });
        state.insert_run(
            data.run,
            RunView {
                id: data.run,
                chat: data.chat,
                bot: data.bot,
                acting,
                command: data.command,
                settles_command: true,
                allow_silent: false,
                origin: neha::record::RunOrigin::User,
                origin_attended: attended,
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
                locale: None,
                queued_at: None,
                message: data.message,
                thread_id,
                subagent: data.subagent,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                result: None,
                delivered: false,
                tainted: None,
                external_taint: None,
                seq: event.seq,
                started: Some(event.seq),
                started_at: Some(event.at),
                finished_at: None,
                status: RunStatus::Running,
                budget_deadline: data.budget_deadline,
                reply: None,
                usage: Some(Usage::default()),
                usage_seq: Seq::ZERO,
                error: None,
                error_code: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                cwd_configured: false,
                once_grant: None,
                once_read_grant: None,
                computer,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
            },
        );
        if attended {
            state.insert_attended_run(data.run);
        }
        if let Some(context) = app_context {
            state.insert_run_app_context(data.run, context);
        }
    }
    state.begin_run(data.run)?;
    Ok(())
}

/// Projects one `RunContext` event into its Run and Conversation state.
pub(super) fn apply_context<S, C>(
    state: &mut S,
    cold: &mut C,
    _event: &Event,
    data: RunContext,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a run context must belong to a queued run",
    )?;
    if run.status != RunStatus::Queued {
        return Err("a run context is recorded before the run starts".to_owned());
    }
    run.cwd = Some(data.working_dir);
    run.cwd_writable = data.writable;
    run.cwd_configured = data.configured;
    Ok(())
}

/// Projects one `RunAccess` event into its Run and Conversation state.
pub(super) fn apply_access<S, C>(
    state: &mut S,
    cold: &mut C,
    _event: &Event,
    data: RunAccess,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a run's access must belong to a started run",
    )?;
    if run.started.is_none() {
        return Err("a run's access is recorded after it starts".to_owned());
    }
    if run.access.is_some() {
        return Err("a run's access is recorded once".to_owned());
    }
    run.access = Some(AccessView {
        full_access: data.full_access,
        grants: data.grants,
        read_grants: data.read_grants,
        cwd_writable: data.cwd_writable,
        computers: data.computers,
    });
    Ok(())
}

/// Projects one `RunFinished` event into its Run and Conversation state.
pub(super) fn apply_finished<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunFinished,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
{
    // A Run ends once: a stop that raced the run's own end must not replace
    // the answer or failure the record already holds. A later end with a
    // different status is ignored; the same status is replayed idempotently
    // because old fixtures and recovery replays may write it again.
    if let Some(run) = state.run(&data.run) {
        if run.status.is_terminal() {
            let run = run.clone();
            retire_terminal_run(state, cold, data.run, run);
            return Ok(());
        }
    } else if optional(cold.terminal_run(&data.run))?.is_some_and(|run| run.status.is_terminal()) {
        // A repeated end for a Run that already left Hot state is harmless.
        return Ok(());
    }
    state.remove_recovered_run(&data.run);
    state.remove_startup_recovered_run(&data.run);
    state.remove_final_recovered_run(&data.run);
    // The commit observer purges this Run's process-local credentials and
    // prompt-consumption marker; Hot still clears the durable resume note.
    // A finished run never resumes, so the per-call plan lists a
    // replay would read are dead weight: the run keeps the newest
    // list for `run_show`.
    state.retain_plan_writes(|(run, _, _), _| *run != data.run);
    state.release_finished_replay_state(data.run);
    super::vault::apply_finished(state, data.run)?;
    state.record_run_finished_usage(data.run, data.usage);
    let projected_usage = Some(state.run_usage(data.run));
    let Some(run) = state.run_mut(&data.run) else {
        return Err("a finished run must have started".to_owned());
    };
    waits::transition(run, WaitTransition::Finish(data.status))?;
    run.reply = data.reply;
    // The end persists the taint its recorder reached. A record written before
    // the field existed keeps `None`, which a reader treats as tainted.
    run.tainted = data.tainted;
    run.external_taint = data.external_taint;
    run.usage = projected_usage;
    run.usage_seq = event.seq;
    run.finished_at = Some(event.at);
    let error = data.error.clone();
    run.error = data.error;
    run.error_code = recorded_error_code(data.error_code.as_deref(), error.as_deref());
    // A finished run never resumes, so its live decision binding
    // and the screenshots it never finished are dead weight.
    state.remove_run_decision(&data.run);
    let screenshot_actions = state
        .run(&data.run)
        .map(|run| {
            run.actions
                .iter()
                .map(|action| action.id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for action in &screenshot_actions {
        state.remove_screenshot_generation(action);
    }
    state.remove_resume_note(&data.run);
    automation::apply_run_finished(state, cold, data.run, data.status, error.as_deref())?;
    state.remove_handoff_run(&data.run);
    state.remove_handoff_since(&data.run);
    state.remove_handoff_observed(&data.run);
    state.remove_observation_required(&data.run);
    state.remove_wait_skip(&data.run);
    state.remove_run_observation(&data.run);
    state.retain_reply_seqs(|(run, _), _| *run != data.run);
    state.follow_run(data.run)?;
    // A finished Run leaves Hot state: close its pending Questions and move
    // every Question of the Run into the cold snapshot, where the historical
    // rows SQL already wrote take over. A repeated end never reaches here.
    // A Run that a stop or a failure ended may have expired its pending
    // Question first in the same batch; that Question is still closed now
    // because its Run ended.
    let ended_early = matches!(data.status, RunStatus::Cancelled | RunStatus::Failed);
    state.update_questions_where(
        |_, question| {
            question.run == data.run
                && (question.pending() || (ended_early && question.expired && !question.closed))
        },
        |_, question| question.closed = true,
    );
    let finished_questions: Vec<(Id, QuestionView)> = state
        .question_entries()
        .filter(|(_, question)| question.run == data.run)
        .map(|(id, question)| (*id, question.clone()))
        .collect();
    for (question_id, question) in finished_questions {
        state.evict_question(&question_id);
        cold.insert_question(question_id, question);
    }
    let Some(finished_run) = state.run(&data.run).cloned() else {
        return Err("a finished run must have started".to_owned());
    };
    retire_terminal_run(state, cold, data.run, finished_run);
    Ok(())
}

/// The failure class one Run end records.
///
/// The class the end itself carries wins. A record written before the end
/// carried one keeps only its failure text, so the fixed sentence an older
/// version wrote for the class names it instead. A cold read keeps no column
/// for the class and resolves the same text, so a Run reads alike from Hot
/// state, from a replay, and from the record.
pub fn recorded_error_code(code: Option<&str>, error: Option<&str>) -> Option<String> {
    code.map(str::to_owned)
        .or_else(|| legacy_error_code(error?).map(str::to_owned))
}

/// The failure class of the fixed sentence an older version wrote for it.
///
/// Before a Run's end carried its failure class, a failed Run kept only the
/// English text the Space wrote. The Space writes every class as one fixed
/// sentence, with numbers, dates, amounts, a transport kind, or a Model name
/// in fixed positions, so a whole-sentence match names the class of such a
/// record. Text that merely quotes a failure phrase inside other wording is
/// none of these sentences and names nothing.
pub fn legacy_error_code(error: &str) -> Option<&'static str> {
    let text = error.strip_prefix("I could not answer: ").unwrap_or(error);
    match text {
        // A final empty reply is the end's own text; every other Model
        // failure reached the loop as a Model error.
        "The Model returned an empty reply." | "the Model returned an empty reply" => {
            Some("empty_reply")
        }
        "the Provider cut the reply at its output limit" => Some("truncated"),
        "the Provider filtered the reply" => Some("filtered"),
        "the Provider closed the stream before the reply was complete" => Some("stream_ended"),
        "the request is larger than the Model's context" => Some("context_too_long"),
        "the Provider's reply did not fit the protocol"
        | "the Deployment's hosted Model service is temporarily unavailable; ask your Deployment Operator to check upstream status" => {
            Some("provider_unavailable")
        }
        _ if FIXED_QUOTA_REFUSALS.contains(&text) => Some("quota_exceeded"),
        _ => legacy_template_code(text),
    }
}

/// The class of a failure sentence that keeps a status, a transport kind, a
/// message, a count, a duration, an amount, a date, or a Model name in a
/// fixed position.
fn legacy_template_code(text: &str) -> Option<&'static str> {
    let http_status = |lead: &str| text.strip_prefix(lead).is_some_and(status_detail);
    [
        ("the Provider rate-limited the call (HTTP ", "rate_limited"),
        ("the Provider rejected the credential (HTTP ", "auth_failed"),
        (
            "the Provider rejected the request (HTTP ",
            "request_rejected",
        ),
        ("the Provider failed (HTTP ", "provider_unavailable"),
    ]
    .into_iter()
    .find(|(lead, _)| http_status(lead))
    .map(|(_, code)| code)
    .or_else(|| provider_unavailable(text))
    .or_else(|| budget_exceeded(text).then_some("budget_exceeded"))
    .or_else(|| quota_exceeded(text).then_some("quota_exceeded"))
    .or_else(|| interrupted_recovery(text).then_some("interrupted"))
}

/// Whether a failure sentence records a Run the service interrupted before it
/// could confirm its last action, so the reader can offer to continue.
fn interrupted_recovery(text: &str) -> bool {
    text.strip_prefix("I could not continue after the interruption: ")
        .is_some_and(|rest| !rest.trim().is_empty())
        || text
            .strip_prefix("the Space stopped before the run finished: ")
            .is_some_and(|rest| !rest.trim().is_empty())
        || text
            .strip_prefix("I stopped while an action was running. Its result is unknown: ")
            .and_then(|rest| rest.strip_suffix(" I did not run it again."))
            .is_some_and(|detail| !detail.trim().is_empty())
}

/// Whether a Provider transport or stream failure wrote the text.
fn provider_unavailable(text: &str) -> Option<&'static str> {
    let transport = text
        .strip_prefix("the Provider could not be reached (")
        .and_then(|rest| rest.split_once("): "))
        .is_some_and(|(kind, detail)| TRANSPORT_KINDS.contains(&kind) && !detail.is_empty());
    let stream = text
        .strip_prefix("the Provider reported an error: ")
        .is_some_and(|message| !message.is_empty());
    (transport || stream).then_some("provider_unavailable")
}

/// The transport kinds a Provider failure sentence names.
const TRANSPORT_KINDS: [&str; 7] = [
    "dns",
    "connection_refused",
    "tls",
    "timeout",
    "policy",
    "stream",
    "other",
];

/// The quota refusals the Space writes with no varying part.
const FIXED_QUOTA_REFUSALS: [&str; 9] = [
    "this Space's Deployment hosted Model access is suspended by the Operator; \
     switch to a Space or Personal Model or contact your Operator",
    "your Account's Deployment hosted access is suspended by the Operator; \
     switch to a Space or Personal Model or contact your Operator",
    "Deployment hosted access for this request is suspended by the Operator; \
     switch to a Space or Personal Model",
    "your Account's hosted access is suspended by the Operator; \
     switch to a Space or Personal Model or contact your Operator",
    "hosted access for this request is suspended by the Operator; \
     switch to a Space or Personal Model",
    "Account credits for this request are exhausted; \
     check Credits in Console or switch to a Space or Personal Model",
    "Deployment hosted Model credit is exhausted; check Billing in Console or switch to a Space or Personal Model",
    "Deployment hosted Models are paused by the Operator; \
     switch to a Space or Personal Model or try again later",
    "cannot verify Space spending quota right now; please try again",
];

/// Whether a Provider failure sentence continues `({status}): {detail}` with
/// a numeric status and a non-empty detail to its end.
fn status_detail(rest: &str) -> bool {
    let Some((status, detail)) = rest.split_once("): ") else {
        return false;
    };
    !status.is_empty() && status.bytes().all(|byte| byte.is_ascii_digit()) && !detail.is_empty()
}

/// Whether the text is the sentence a Run budget wrote when it stopped the Run.
fn budget_exceeded(text: &str) -> bool {
    const STOPPED: &str = "I stopped this run at its next safe point because it reached its ";
    let Some(rest) = text.strip_prefix(STOPPED) else {
        return false;
    };
    if rest == "Action limit." || rest == "wall-clock limit." {
        return true;
    }
    if let Some(rest) = rest.strip_prefix("Action limit: actions used: ") {
        let Some((used, rest)) = take_digits(rest) else {
            return false;
        };
        if has_leading_zero(used) {
            return false;
        }
        let Some(rest) = rest.strip_prefix(" (limit: ") else {
            return false;
        };
        let Some((limit, rest)) = take_digits(rest) else {
            return false;
        };
        return rest == ")." && !has_leading_zero(limit);
    }
    let Some(rest) = rest.strip_prefix("wall-clock limit: ") else {
        return false;
    };
    let Some(rest) = take_duration(rest) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(" elapsed (limit: ") else {
        return false;
    };
    take_duration(rest).is_some_and(|rest| rest == ").")
}

/// Whether a quota refusal wrote the text.
fn quota_exceeded(text: &str) -> bool {
    const OWNER_ADMIN: &str =
        "; ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
    const MEMBER_ADMIN: &str =
        "; ask a Space Admin to adjust the limit or switch a private Bot to a Personal Model";
    const OPERATOR: &str =
        "); ask your Deployment Operator for more credit or switch to a Space or Personal Model";
    const ACCOUNT_CONSOLE: &str =
        "); check Billing in Console or switch to a Space or Personal Model";
    const ACCOUNT_CREDITS_CONSOLE: &str =
        " credits); check Credits in Console or switch to a Space or Personal Model";
    const UNPRICED: &str = "\" has no configured price; ask a Space Admin to set its price or mark it Free ($0) in Settings -> Models";
    if let Some(rest) = text.strip_prefix("your monthly Space Model spending limit is reached (") {
        let rest = take_money(rest)
            .and_then(|rest| rest.strip_prefix(" / "))
            .and_then(take_money)
            .and_then(|rest| rest.strip_prefix(", resets "));
        return rest
            .and_then(take_date)
            .is_some_and(|rest| rest.strip_prefix(')') == Some(OWNER_ADMIN));
    }
    if let Some(rest) =
        text.strip_prefix("the monthly Space Model spending limit was reached (resets ")
    {
        return take_date(rest).is_some_and(|rest| rest.strip_prefix(')') == Some(MEMBER_ADMIN));
    }
    if let Some(rest) =
        text.strip_prefix("this Space enforces monthly spending limits, and Model \"")
    {
        let Some((name, tail)) = rest.split_once(UNPRICED) else {
            return false;
        };
        return !name.is_empty() && !name.contains('"') && tail.is_empty();
    }
    if let Some(rest) =
        text.strip_prefix("this Space's Deployment hosted Model credit is exhausted (")
    {
        return take_money(rest)
            .and_then(|rest| rest.strip_prefix(" / "))
            .and_then(take_money)
            == Some(OPERATOR);
    }
    if let Some(rest) = text.strip_prefix("your Account credits are exhausted (") {
        return take_credits(rest)
            .and_then(|rest| rest.strip_prefix(" / "))
            .and_then(take_credits)
            == Some(ACCOUNT_CREDITS_CONSOLE);
    }
    if let Some(rest) = text.strip_prefix("your Account Deployment credit is exhausted (") {
        return take_money(rest)
            .and_then(|rest| rest.strip_prefix(" / "))
            .and_then(take_money)
            == Some(ACCOUNT_CONSOLE);
    }
    false
}

/// Splits one formatted Credits count (`0`, `< 1`, `1,850`) from a quota sentence.
fn take_credits(text: &str) -> Option<&str> {
    if let Some(rest) = text.strip_prefix("< 1") {
        return Some(rest);
    }
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        if ch.is_ascii_digit() || ch == ',' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let token = &text[..end];
    if token.starts_with(',') || token.ends_with(',') || token.contains(",,") {
        return None;
    }
    Some(&text[end..])
}

/// Splits the leading ASCII digits of a sentence from the rest of it.
fn take_digits(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    (end > 0).then(|| (&text[..end], &text[end..]))
}

/// Whether a count the Space writes carries a leading zero it never prints.
fn has_leading_zero(digits: &str) -> bool {
    digits.len() > 1 && digits.starts_with('0')
}

/// Splits one duration the Run budget writes (`30s`, `1.500s`) from the rest
/// of a sentence.
fn take_duration(text: &str) -> Option<&str> {
    let (seconds, mut rest) = take_digits(text)?;
    if has_leading_zero(seconds) {
        return None;
    }
    if let Some(after_dot) = rest.strip_prefix('.') {
        let (millis, after) = take_digits(after_dot)?;
        if millis.len() != 3 {
            return None;
        }
        rest = after;
    }
    rest.strip_prefix('s')
}

/// Splits one amount of Model spending the quota gate writes (`$1.2345`)
/// from the rest of a sentence.
fn take_money(text: &str) -> Option<&str> {
    let (dollars, rest) = take_digits(text.strip_prefix('$')?)?;
    if has_leading_zero(dollars) {
        return None;
    }
    let (fraction, rest) = take_digits(rest.strip_prefix('.')?)?;
    (2..=6).contains(&fraction.len()).then_some(rest)
}

/// Splits one calendar date the quota gate writes (`2026-12-01`) from the
/// rest of a sentence.
fn take_date(text: &str) -> Option<&str> {
    let (year, rest) = take_digits(text)?;
    let (month, rest) = take_digits(rest.strip_prefix('-')?)?;
    let (day, rest) = take_digits(rest.strip_prefix('-')?)?;
    (year.len() == 4 && month.len() == 2 && day.len() == 2).then_some(rest)
}

/// Projects one `RunStep` event into its Run and Conversation state.
pub(super) fn apply_step<S: StateAccess, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunStep,
) -> Result<(), String> {
    let run = run_mut_at(state, cold, data.run, "a step must belong to a started run")?;
    run.steps.push(StepView {
        index: data.step,
        usage: data.usage,
        tool_calls: data.tool_calls,
        web_activities: data.web_activities,
        skipped: data.skipped,
    });
    if state.record_run_step_usage(data.run, data.step, data.usage) {
        state.refresh_run_usage(data.run, event.seq)?;
    }
    // The step's own record now holds every skipped call, so the
    // interim list a wait recorded is no longer needed.
    state.remove_wait_skip(&data.run);
    // A guarded step that recorded the screenshot it needed is
    // the one step the guard covers: the next Model decision may
    // act on what it sees.
    if state.handoff_run_contains(&data.run) && state.remove_handoff_observed(&data.run) {
        state.remove_handoff_run(&data.run);
        state.remove_handoff_since(&data.run);
    }
    Ok(())
}

/// Projects one `ActionStarted` event into its Run and Conversation state.
pub(super) fn apply_action_started<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: ActionStarted,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    // A script action carries the identity the Space dispatched,
    // resolved before it started. A call that never runs has none,
    // so it never consumes the first-run consent; a record written
    // before identities existed has none either.
    let acting = event.acting;
    let run = required_run(
        state,
        cold,
        data.run,
        "an action must belong to a started run",
    )?;
    let group = state.is_threaded_container(run.chat);
    let bot = run.bot;
    // An action a record wrote before a Run could reach more than one
    // Computer has no target of its own; the Run's Computer answers for it.
    let target = data.computer.or(run.computer);
    let targets_home = data.computer.is_none() || data.computer == run.computer;
    let pair = target.map(|computer| (computer, bot));
    // Only a Local Computer gates a skill's first script run. A Hosted
    // Computer's scripts run without a consent, so their actions must not
    // grant the Acting User a Local script's first-run answer.
    let local = target
        .or_else(|| state.bot(&bot).map(|bot| bot.computer))
        .and_then(|computer| state.computer(&computer))
        .is_some_and(|computer| computer.kind == "local");
    // The action start checkpoints the calls the step already
    // skipped before it: a restart before the step completes reads
    // them at their positions instead of matching their tools
    // against later actions.
    if !data.skipped.is_empty() {
        state.insert_wait_skip(data.run, data.skipped.clone());
    }
    if !group
        && local
        && let (Some(skill), Some(script), Some(acting)) = (data.skill, data.script.clone(), acting)
    {
        state.insert_script_run((bot, acting, skill, script));
    }
    let screenshot = targets_home
        && data.server.is_none()
        && neha::tool::observes_screen_result(&data.tool, &data.arguments, false);
    state.insert_run_decision(data.run, data.decision);
    if screenshot && let Some(pair) = pair {
        let generation = state.screen_generation(pair.0, pair.1);
        state.insert_screenshot_generation(data.action, generation);
    }
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "an action must belong to a started run",
    )?;
    run.once_grant = None;
    run.once_read_grant = None;
    run.actions.push(ActionView {
        id: data.action,
        step: data.step,
        tool: data.tool,
        arguments: data.arguments.clone(),
        server: data.server,
        // The view keeps only the target a record wrote. A Home action stays
        // `None`, which is what every reader before Grants saw.
        computer: data.computer,
        skill: data.skill,
        script: data.script,
        script_sha256: data.script_sha256,
        finished: false,
        status: ActionStatus::Unknown,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        refused_reason: None,
        refused_computer: None,
    });
    Ok(())
}

/// Projects one `ActionFinished` event into its Run and Conversation state.
pub(super) fn apply_action_finished<S, C>(
    state: &mut S,
    cold: &mut C,
    _event: &Event,
    data: ActionFinished,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a finished action must belong to a started run",
    )?;
    let pair = run.computer.map(|computer| (computer, run.bot));
    let action = run
        .actions
        .iter_mut()
        .find(|action| action.id == data.action)
        .ok_or("a finished action must have started")?;
    action.finished = true;
    action.status = data.status;
    action.shell = data.shell;
    action.output = data.output;
    action.truncated = data.truncated;
    action.omitted_bytes = data.omitted_bytes;
    action.error = data.error;
    action.refused_reason = data.refused_reason;
    action.refused_computer = data.refused_computer;
    let recorded_image = data.image.is_some();
    let observed =
        neha::tool::observes_screen_result(&data.tool, &action.arguments, recorded_image);
    action.image = data.image;
    // A fresh screenshot of the built-in tool on the Run's Home Computer, with
    // the picture the record keeps, is the observation a handoff resume asked
    // for: after it the run may act on what it sees. A failed screenshot, a
    // server's tool that merely shares the name, and an observation on a
    // granted Computer leave the Home screen guard on.
    // A semantic `browser_snapshot` reads page text, not pixels: it must not
    // clear the screen's pixel/resolution re-observation lock after a handoff
    // or a resize.
    let targets_home = action.computer.is_none() || action.computer == run.computer;
    let screenshot = targets_home
        && data.server.is_none()
        && observed
        && data.tool != neha::tool::BROWSER_SNAPSHOT
        && data.status == neha::record::ActionStatus::Succeeded;
    if screenshot
        && neha::tool::clears_observation(&data.tool)
        && state.handoff_run_contains(&data.run)
    {
        // The observation is recorded, but the reply that asked
        // the input without it is still running: the guard clears
        // when the step completes.
        state.insert_handoff_observed(data.run);
    }
    // The picture shows the screen as the generation it was taken
    // at holds it: a screenshot whose result lands after a control
    // change or resume keeps the look it took, so the change makes
    // it stale.
    let started_at = state.remove_screenshot_generation(&data.action);
    if screenshot && let Some(pair) = pair {
        let generation = started_at.unwrap_or_else(|| state.screen_generation(pair.0, pair.1));
        state.insert_run_observation(data.run, generation);
    }
    // The record says whether this action's refusal left the run
    // owing a fresh look, so a restart refuses every later screen
    // input until a new decision binds a screenshot.
    if data.observation_required {
        state.insert_observation_required(data.run);
    }
    Ok(())
}

/// Projects the exact answer of one Subagent tool call.
pub(super) fn apply_subagent_answered<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: neha::record::SubagentAnswered,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = required_run(
        state,
        cold,
        data.run,
        "a Subagent answer must belong to a started run",
    )?;
    if run.subagent.is_some() {
        return Err("only a parent Run answers a Subagent call".to_owned());
    }
    if event.author != Author::Bot(run.bot) || event.acting != Some(run.acting) {
        return Err("a Subagent answer is written by the answering Bot".to_owned());
    }
    if !run.status.is_active() {
        return Err("a finished Run cannot answer a Subagent call".to_owned());
    }
    state.insert_subagent_answer((data.run, data.step, data.call), data.answer);
    Ok(())
}

/// Projects one `RunReply` event into its Run and Conversation state.
pub(super) fn apply_reply<S: StateAccess, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunReply,
) -> Result<(), String> {
    let run = required_run(
        state,
        cold,
        data.run,
        "a reply must belong to a started run",
    )?;
    if event.author != Author::Bot(run.bot) || event.acting != Some(run.acting) {
        return Err("a reply is written by the Bot acting for its User".to_owned());
    }
    let (run_bot, run_chat, run_acting) = (run.bot, run.chat, run.acting);
    let parent_thread =
        optional(cold.message(run.message, run_chat))?.and_then(|message| message.thread_id);
    let pair = run.computer.map(|computer| (computer, run_bot));
    // A reply consumes exactly the steered Messages the request read. The
    // record's own list decides the input a replay rebuilds, so a list that
    // names a Message the Run never steered, or a Message an earlier reply
    // already consumed, is not a state this Space can replay.
    if !data.consumed_steers.is_empty() {
        let steered = state
            .run_steer(&data.run)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let already: std::collections::HashSet<Id> = state
            .reply(&data.run)
            .map(|replies| {
                replies
                    .iter()
                    .flat_map(|reply| reply.consumed_steers.iter().copied())
                    .collect()
            })
            .unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        for message in &data.consumed_steers {
            if !steered.contains(message) {
                return Err("a reply consumes only a Message that steered its Run".to_owned());
            }
            if !seen.insert(*message) || already.contains(message) {
                return Err("a steered Message is consumed by one reply".to_owned());
            }
        }
    }
    // The reply records the observation the Model decided from, so
    // its dispatch and a replay judge the screen against the same
    // look.
    state.insert_run_decision(data.run, data.decision);
    // A decision that bound the run's last picture while the screen
    // still stood at that picture's generation is the fresh look a
    // refused input asked for. A handoff between that decision and
    // the reply keeps the requirement on: the reply acted on a
    // screen the User changed.
    if let Some(pair) = pair
        && let Some(observed) = state.run_observation(&data.run).copied()
        && data.decision == Some(observed)
        && observed == state.screen_generation(pair.0, pair.1)
    {
        state.remove_observation_required(&data.run);
    }
    state.insert_reply_seq((data.run, data.step), event.seq);
    // A Subagent's last content is its result even after RunFinished removes
    // the reply history. A main reply marks each delivered child, so the
    // consumption ledger survives that same removal.
    let (is_subagent, content) = match run_at(state, cold, data.run)? {
        Some(run) => (run.subagent.is_some(), data.content.clone()),
        None => (false, None),
    };
    if is_subagent
        && data.calls.is_empty()
        && let Some(content) = content
    {
        let run = run_mut_at(
            state,
            cold,
            data.run,
            "a reply must belong to a started run",
        )?;
        run.result = Some(content);
    }
    for child in &data.consumed_deliveries {
        let child_run = required_run(state, cold, *child, "a delivery must name an existing Run")?
            .view()
            .clone();
        let child_thread = optional(cold.message(child_run.message, child_run.chat))?
            .and_then(|message| message.thread_id);
        if child_run.subagent.is_none()
            || child_run.bot != run_bot
            || child_run.chat != run_chat
            || child_run.acting != run_acting
            || child_thread != parent_thread
            || !child_run.status.is_terminal()
            || child_run.delivered
        {
            return Err("a reply consumes one terminal Subagent of its Thread".to_owned());
        }
        let delivered = run_mut_at(state, cold, *child, "a delivery must name an existing Run")?;
        delivered.delivered = true;
    }
    if state.record_run_reply_usage(data.run, data.step, data.usage) {
        state.refresh_run_usage(data.run, event.seq)?;
    }
    state.reply_entry(data.run).push(data);
    Ok(())
}

/// Projects one `RunSteered` event into its Run's pending input.
///
/// The projection is strict about identity and ownership: the Run must exist
/// and still be working, its acting User must be the author, and the Message
/// must be that User's Message in the Run's Conversation. The write path
/// checks the same rules against the Bot's one active Run.
pub(super) fn apply_steered<S, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunSteered,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(sender) = event.author else {
        return Err("a steer is written by the User it came from".to_owned());
    };
    let run = required_run(
        state,
        cold,
        data.run,
        "a steer must belong to an existing Run",
    )?;
    if run.status != RunStatus::Running {
        return Err("a steer joins only a working Run".to_owned());
    }
    if run.acting != sender {
        return Err("a steer names the User its Run acts for".to_owned());
    }
    let message = required(
        cold.message(data.message, run.chat),
        "a steer names a recorded Message",
    )?;
    if message.chat != run.chat || message.author != Author::User(sender) {
        return Err("a steer's Message belongs to its Run and its User".to_owned());
    }
    // An explicit address revokes a silent-eligible Run's permission for the
    // rest of its life, and this entry keeps that fact after the Message
    // leaves Hot History. A Reply is an explicit form of address, matching
    // admission: a Run whose Message replies to anything is not unaddressed.
    let addressed =
        message.all_bots || message.mentions.contains(&run.bot) || message.reply_to.is_some();
    let steer_context =
        (!message.app_context.is_empty()).then(|| (message.seq, message.app_context.clone()));
    let steers = state.run_steer_entry(data.run);
    if steers.contains(&data.message) {
        return Err("a Message steers a Run once".to_owned());
    }
    steers.push(data.message);
    cold.record_run_steer(data.run, data.message, event.seq);
    // A Handoff suppresses the reply only until the next User steer: a Run the
    // User addresses again must answer, so the new steer clears the entry.
    state.remove_handed_off_run(&data.run);
    if addressed {
        state.insert_addressed_by_steer_run(data.run);
    }
    if let Some(context) = steer_context {
        state.insert_run_steer_context((data.run, data.message), context);
    }
    Ok(())
}

/// Projects one `RunWaiting` event into its Run and Conversation state.
pub(super) fn apply_waiting<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunWaiting,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let (author, acting) = (event.author, event.acting);
    let run = run_mut_at(state, cold, data.run, "a wait must belong to a started run")?;
    let answering = data.answer.is_some();
    // The Bot writes the wait it stood aside with; the acting
    // User writes the answer.
    let bot_wait = match (author, acting) {
        (Author::Bot(bot), Some(user)) => bot == run.bot && user == run.acting,
        _ => false,
    } && !answering;
    match (author, acting, answering) {
        (Author::Bot(bot), Some(user), false) if bot == run.bot && user == run.acting => {}
        (Author::User(answerer), Some(user), true) if answerer == user && user == run.acting => {}
        _ => {
            return Err("a wait is written by the run's Bot or answered by its User".to_owned());
        }
    }
    waits::transition(
        run,
        WaitTransition::ScreenWait {
            reason: data.reason,
            text: data.text,
            answer: data.answer,
            request: data.request,
            computer: data.computer.or(run.computer),
        },
    )?;
    // The wait records the calls its step skipped before it, so
    // the resume reads them at their positions.
    if !data.skipped.is_empty() {
        state.insert_wait_skip(data.run, data.skipped.clone());
    }
    // The Bot's wait parks the reply its screen-input calls belong
    // to, so a resume rechecks the screen against the observation
    // the Model decided from.
    if bot_wait {
        state.insert_run_decision(data.run, data.decision);
    }
    state.follow_run(data.run)?;
    Ok(())
}

/// Projects one `RunResumed` event into its Run and Conversation state.
pub(super) fn apply_resumed<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunResumed,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a resume must belong to a started run",
    )?;
    if !matches!(event.author, Author::Bot(bot) if bot == run.bot)
        || event.acting != Some(run.acting)
    {
        return Err("a resume is written by the run's Bot acting for its User".to_owned());
    }
    waits::transition(run, WaitTransition::ScreenResume(data.reason))?;
    // The resumed run continues through the interrupted-run path:
    // the pump must pick it up, and its first request reads the
    // sentence the resume recorded.
    state.insert_recovered_run(data.run);
    state.insert_resume_note(data.run, data.instruction);
    // A User gave a screen back: the run must look again before
    // it acts on what it sees.
    if matches!(
        data.reason,
        RunResumeReason::Control | RunResumeReason::ControlRequestAccepted
    ) {
        state.insert_handoff_run(data.run);
        state.insert_handoff_since(data.run, event.seq);
        state.remove_handoff_observed(&data.run);
        // A resume moves no generation of its own: the claim,
        // release, expiry, or move that ended the control already
        // counted it, and the Computer heard that count with the
        // control notice. The worker and the Space therefore judge
        // every action against the same number.
    }
    state.follow_run(data.run)?;
    Ok(())
}

/// Records the screen generation change used to assess screenshot freshness.
pub(super) fn apply_screen_control<S>(
    state: &mut S,
    _event: &Event,
    data: ScreenControl,
) -> Result<(), String>
where
    S: StateAccess,
{
    // Who holds a screen's keyboard and mouse is the live state of
    // the screens, which the Space keeps while a viewer is
    // connected. What a replayed projection needs is how many
    // control transitions the screen has had: a picture a run took
    // before one shows a screen a User has changed since.
    let pair = match data.action {
        ScreenControlAction::Moved => state
            .screen_moved_from(&data.bot)
            .copied()
            .map(|from| (from, data.bot)),
        ScreenControlAction::Claimed
        | ScreenControlAction::Released
        | ScreenControlAction::Expired => state.bot(&data.bot).map(|bot| (bot.computer, bot.id)),
    };
    if let Some(pair) = pair {
        let key = state.screen_key(pair.0, pair.1);
        *state.screen_generation_entry_or_default(key) += 1;
    }
    Ok(())
}

/// Projects one `RunPlanned` event into its Run and Conversation state.
pub(super) fn apply_planned<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: RunPlanned,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    // Every check runs before anything changes: a refused event
    // leaves the projection exactly as it was.
    let run = required_run(
        state,
        cold,
        data.run,
        "a plan write must belong to an existing run",
    )?;
    let (bot, acting, status) = (run.bot, run.acting, run.status);
    if status != RunStatus::Running {
        return Err("a plan write belongs to a running run".to_owned());
    }
    if !matches!(event.author, Author::Bot(author) if author == bot) {
        return Err("a plan write is written by the run's Bot".to_owned());
    }
    if event.acting != Some(acting) {
        return Err("a plan write names the User the run acts for".to_owned());
    }
    // The write answers one call the recorded reply asked for,
    // and its list is the one that call asked for: a write for a
    // call that never asked for a plan, a refused call, or a list
    // its arguments do not name is no plan.
    let asked = state.reply(&data.run).is_some_and(|replies| {
        replies.iter().any(|reply| {
            reply.step == data.step
                && reply.calls.iter().any(|call| {
                    call.call == data.call
                        && requested_plan(call).is_some_and(|entries| entries == data.entries)
                })
        })
    });
    if !asked {
        return Err("a plan write answers a recorded plan call".to_owned());
    }
    if state
        .plan_write(&(data.run, data.step, data.call.clone()))
        .is_some()
    {
        return Err("a plan write is recorded once".to_owned());
    }
    state.insert_plan_write((data.run, data.step, data.call), data.entries.clone());
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a plan write must belong to an existing run",
    )?;
    run.plan = data.entries;
    let chat = run.chat;
    state.project_chat_view(chat)?;
    Ok(())
}

/// Projects one `PlanUpdated` event onto its work surface `(chat, thread?)`.
pub(super) fn apply_plan_updated<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PlanUpdated,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let author_id = match event.author {
        Author::Bot(id) | Author::User(id) => id,
    };
    let updated_at = event.at;
    let plan = |entries: Vec<neha::record::PlanEntry>| {
        (!entries.is_empty()).then_some(WorkPlan {
            entries,
            updated_at,
            updated_by: Some(author_id),
        })
    };
    if let Some(run_id) = data.run {
        // A Bot write answers one recorded `plan` call of its running main Run
        // on the same work surface.
        let run = required_run(
            state,
            cold,
            run_id,
            "a plan write must belong to an existing run",
        )?;
        let (bot, acting, status, chat, message, subagent, thread_id) = (
            run.bot,
            run.acting,
            run.status,
            run.chat,
            run.message,
            run.subagent,
            run.thread_id,
        );
        if status != RunStatus::Running {
            return Err("a plan write belongs to a running run".to_owned());
        }
        if !matches!(event.author, Author::Bot(author) if author == bot) {
            return Err("a plan write is written by the run's Bot".to_owned());
        }
        if event.acting != Some(acting) {
            return Err("a plan write names the User the run acts for".to_owned());
        }
        if subagent.is_some() {
            return Err("a Subagent does not write work progress".to_owned());
        }
        if chat != data.chat {
            return Err("a plan write belongs to its run's conversation".to_owned());
        }
        let expected_thread = if state.is_threaded_container(chat) {
            Some(thread_id.unwrap_or(message))
        } else {
            None
        };
        if data.thread != expected_thread {
            return Err("a plan write belongs to its run's work surface".to_owned());
        }
        let (Some(step), Some(call)) = (data.step, data.call.as_deref()) else {
            return Err("a plan write names its step and call".to_owned());
        };
        let asked = state.reply(&run_id).is_some_and(|replies| {
            replies.iter().any(|reply| {
                reply.step == step
                    && reply.calls.iter().any(|recorded| {
                        recorded.call == call
                            && requested_plan(recorded)
                                .is_some_and(|entries| entries == data.entries)
                    })
            })
        });
        if !asked {
            return Err("a plan write answers a recorded plan call".to_owned());
        }
        if state.plan_write(&(run_id, step, call.to_owned())).is_some() {
            return Err("a plan write is recorded once".to_owned());
        }
        state.insert_plan_write((run_id, step, call.to_owned()), data.entries.clone());
        let plan = plan(data.entries);
        if let Some(thread) = data.thread {
            let Some(view) = optional(cold.group_thread_mut(chat, thread))? else {
                return Err("a plan write names an existing Thread".to_owned());
            };
            view.work_plan_summary = plan.as_ref().map(WorkPlanSummary::from);
            view.work_plan = plan;
        } else {
            let Some(view) = state.chat_mut(&chat) else {
                return Err("a plan write names an existing Chat".to_owned());
            };
            // A 1:1 Chat persists only the entries and their update time, so
            // `updated_by` is not kept on the Chat surface.
            let plan = plan.map(|mut plan| {
                plan.updated_by = None;
                plan
            });
            view.work_plan_summary = plan.as_ref().map(WorkPlanSummary::from);
            view.work_plan = plan;
            state.project_chat_view(chat)?;
        }
        return Ok(());
    }
    // A User clears stale progress on a work surface with no active Run.
    match event.author {
        Author::User(actor) if event.acting.is_none() && state.user(&actor).is_some() => {}
        _ => return Err("a plan clear is written by the User".to_owned()),
    }
    if !data.entries.is_empty() {
        return Err("a User plan clear holds no entries".to_owned());
    }
    if data.step.is_some() || data.call.is_some() {
        return Err("a User plan clear names no step or call".to_owned());
    }
    if let Some(thread) = data.thread {
        if !state.is_threaded_container(data.chat) {
            return Err("a plan clear names an existing Thread".to_owned());
        }
        if state.runs().any(|run| {
            run.chat == data.chat
                && run.status.is_active()
                && run.thread_id.unwrap_or(run.message) == thread
        }) {
            return Err("a plan clear requires no active Run".to_owned());
        }
        if cold
            .tasks()
            .any(|task| task.group == data.chat && task.thread == thread)
        {
            return Err("a plan clear cannot clear a Task-bound Thread".to_owned());
        }
        let Some(view) = optional(cold.group_thread_mut(data.chat, thread))? else {
            return Err("a plan clear names an existing Thread".to_owned());
        };
        view.work_plan = None;
        view.work_plan_summary = None;
    } else {
        if state.container_kind(data.chat) != Some(ContainerKind::Chat) {
            return Err("a plan clear names an existing Chat".to_owned());
        }
        if state
            .runs()
            .any(|run| run.chat == data.chat && run.status.is_active())
        {
            return Err("a plan clear requires no active Run".to_owned());
        }
        let Some(view) = state.chat_mut(&data.chat) else {
            return Err("a plan clear names an existing Chat".to_owned());
        };
        view.work_plan = None;
        view.work_plan_summary = None;
        state.project_chat_view(data.chat)?;
    }
    Ok(())
}

impl State {
    /// Whether a Run handed work off and read no newer User steer after it.
    ///
    /// Completion suppresses a trailing final reply only when this is true:
    /// the Handoff Message already posted the next stage, so any later text
    /// would be a duplicate bubble. A steer after the last Handoff clears the
    /// entry, and a Run that never handed work off has none. The entry is Hot
    /// State, so a cold History eviction and a restart keep the same answer.
    #[must_use]
    pub fn run_handed_off_without_later_steer(&self, run: Id) -> bool {
        self.handed_off_runs.contains(&run)
    }

    /// Whether a Message that steered this Run addressed its Bot explicitly.
    ///
    /// A silent-eligible Run stops being silent once a User asks it something
    /// directly, whether by `@name`, `@all`, or a Reply to one of its Messages.
    /// The entry is Hot State, so a cold History eviction and a restart keep
    /// the same answer.
    #[must_use]
    pub fn run_addressed_by_steer(&self, run: Id) -> bool {
        self.addressed_by_steer_runs.contains(&run)
    }

    /// Whether the Run took an Action whose effect a User can see outside the
    /// record.
    ///
    /// The list is deliberately conservative: a server's tool, a skill's
    /// script, a write, a screen input, and every unknown name count as a
    /// visible effect, so a new tool stays audible until it is named here.
    #[must_use]
    pub fn run_has_visible_side_effect(&self, run: Id) -> bool {
        self.runs.get(&run).is_some_and(|view| {
            view.actions.iter().any(|action| {
                action.server.is_some()
                    || !(Self::action_has_no_visible_effect(&action.tool)
                        || (view.origin == neha::record::RunOrigin::ProcessEvent
                            && action.tool == neha::tool::PROCESS_WRITE))
            })
        }) || self.run_deleted_credential(run)
    }

    /// Whether the Run deleted a stored credential.
    ///
    /// A deleted credential is visible outside the reply, but the Vault records
    /// the removal as an answer instead of an Action, so the Action scan would
    /// miss it.
    fn run_deleted_credential(&self, run: Id) -> bool {
        self.run_replies(run).iter().any(|reply| {
            reply.calls.iter().any(|call| {
                call.server.is_none()
                    && call.tool == neha::tool::DELETE_CREDENTIAL
                    && self
                        .vault_answers
                        .contains_key(&(run, reply.step, call.call.clone()))
            })
        })
    }

    /// Whether `view` successfully presented at least one `view` or `widget` Card.
    #[must_use]
    pub fn view_presented_view_card(view: &crate::state::RunView) -> bool {
        view.actions.iter().any(|action| {
            action.server.is_none()
                && (action.tool == neha::tool::PRESENT_CARD
                    || action.tool == neha::tool::PRESENT_TASK_STATUS
                    || action.tool == neha::tool::PRESENT_WIDGET)
                && action.status == ActionStatus::Succeeded
        })
    }

    /// Whether `view` presented a `view` or `widget` Card and read no newer
    /// User steer afterward, so the Run may end cleanly without trailing prose.
    #[must_use]
    pub fn view_presented_view_card_without_later_steer(
        &self,
        view: &crate::state::RunView,
    ) -> bool {
        let Some(last_card_step) = view
            .actions
            .iter()
            .filter(|action| {
                action.server.is_none()
                    && (action.tool == neha::tool::PRESENT_CARD
                        || action.tool == neha::tool::PRESENT_TASK_STATUS
                        || action.tool == neha::tool::PRESENT_WIDGET)
                    && action.status == ActionStatus::Succeeded
            })
            .map(|action| action.step)
            .max()
        else {
            return false;
        };
        if !self.unconsumed_steers(view.id).is_empty() {
            return false;
        }
        !self
            .run_replies(view.id)
            .iter()
            .any(|reply| reply.step > last_card_step && !reply.consumed_steers.is_empty())
    }

    /// Whether this Run presented a declarative `view` Card and read no newer
    /// User steer afterward.
    #[must_use]
    pub fn run_presented_view_card(&self, run: Id) -> bool {
        self.runs
            .get(&run)
            .is_some_and(|view| self.view_presented_view_card_without_later_steer(view))
    }

    /// Whether the Run may end without a Message at this step.
    ///
    /// A Run with a recorded Handoff and no newer steer, or one that already
    /// presented a declarative `view` Card with no newer steer, ends cleanly
    /// without trailing prose; an unaddressed Run admitted with `allow_silent`
    /// ends silently only while no explicit address reached it and no Action
    /// changed something a User would notice.
    #[must_use]
    pub fn run_may_end_silently(&self, run: Id) -> bool {
        self.runs
            .get(&run)
            .is_some_and(|view| self.view_may_end_silently(view))
    }

    /// Whether one Run in Hot state may end without a Message under an
    /// explicit `allow_silent` flag.
    #[must_use]
    pub fn run_may_end_silently_with(&self, run: Id, allow_silent: bool) -> bool {
        self.runs
            .get(&run)
            .is_some_and(|view| self.view_may_end_silently_with(view, allow_silent))
    }

    /// Whether one Run view may end without a Message.
    ///
    /// Recovery reads a Run view it may not have projected yet, so the rule
    /// takes the view itself and reads the indexes by id.
    #[must_use]
    pub fn view_may_end_silently(&self, view: &crate::state::RunView) -> bool {
        self.view_may_end_silently_with(view, view.allow_silent)
    }

    /// Whether one Run view may end without a Message under an explicit
    /// `allow_silent` flag.
    #[must_use]
    pub fn view_may_end_silently_with(
        &self,
        view: &crate::state::RunView,
        allow_silent: bool,
    ) -> bool {
        if self.run_handed_off_without_later_steer(view.id)
            || self.view_presented_view_card_without_later_steer(view)
        {
            return true;
        }
        allow_silent
            && !self.run_addressed_by_steer(view.id)
            // An Automation, ProcessEvent, or SubagentDelivery wake checks its
            // work with tools (shell, browser, process_*, MCP) that leave no
            // Action the silent rule recognizes, then answers NO_REPLY when
            // nothing needs the User. Its own `allow_silent` admission and a
            // newer steer are the whole silence rule.
            && (matches!(
                view.origin,
                neha::record::RunOrigin::Automation
                    | neha::record::RunOrigin::ProcessEvent
                    | neha::record::RunOrigin::SubagentDelivery
            ) || view.input.is_some()
                || !self.run_has_visible_side_effect(view.id))
    }

    /// Whether one Action leaves nothing for a silent reply to hide.
    ///
    /// Reads, record writes, and requests the User already saw have no effect
    /// the Bot could be reporting. Everything else may have changed state a
    /// User can observe.
    pub fn action_has_no_visible_effect(tool: &str) -> bool {
        matches!(
            tool,
            neha::tool::READ_FILE
                | neha::tool::LIST_FILES
                | neha::tool::SKILL
                | neha::tool::SCREENSHOT
                | neha::tool::LIST_MEMORIES
                | neha::tool::SEARCH_HISTORY
                | neha::tool::READ_HISTORY
                | neha::tool::LIBRARY_SEARCH
                | neha::tool::GROUP_READ
                | neha::tool::GROUP_SEARCH
                | neha::tool::CANVAS_READ
                | neha::tool::PLAN
                | neha::tool::TASK_LIST
                | neha::tool::SUBAGENT_LIST
                | neha::tool::REMEMBER
                | neha::tool::FORGET
                | neha::tool::REQUEST_CREDENTIAL
                | neha::tool::LIST_CREDENTIALS
                | neha::tool::ASK_USER
                | neha::tool::REQUEST_CONTROL
                | "request_takeover"
                // A meta tool that only loads tool schemas from the Space.
                | neha::tool::LOAD_TOOLS
                // Reading a process adds no observable change; a ProcessEvent
                // Run's watch renewal must be able to stay silent.
                | neha::tool::PROCESS_READ
                | neha::tool::PROCESS_LIST
        )
    }

    /// Records one billed Model reply. Retries are distinct calls even when
    /// they share a step number.
    #[cfg(any(test, feature = "test-support"))]
    pub fn record_run_reply_usage(&mut self, run: Id, step: u32, usage: Option<Usage>) -> bool {
        StateAccess::record_run_reply_usage(self, run, step, usage)
    }

    /// Records a legacy RunStep that has no billed reply of its own.
    #[cfg(any(test, feature = "test-support"))]
    pub fn record_run_step_usage(&mut self, run: Id, step: u32, usage: Option<Usage>) -> bool {
        StateAccess::record_run_step_usage(self, run, step, usage)
    }

    /// Adds usage a terminal event reports for calls with no reply or step event,
    /// such as a Provider stream that failed before its reply was recorded.
    #[cfg(any(test, feature = "test-support"))]
    pub fn record_run_finished_usage(&mut self, run: Id, usage: Option<Usage>) -> bool {
        StateAccess::record_run_finished_usage(self, run, usage)
    }

    /// Returns the authoritative total a terminal event should report.
    pub fn finished_usage(&self, run: Id, terminal: Option<Usage>) -> Usage {
        StateAccess::finished_usage(self, run, terminal)
    }

    /// Returns the deduplicated usage of one Run's recorded Model calls.
    #[must_use]
    pub fn run_usage(&self, run: Id) -> Usage {
        StateAccess::run_usage(self, run)
    }

    /// Refreshes the Run view's usage from the same deduplicated ledger.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refresh_run_usage(&mut self, run: Id, seq: Seq) -> Result<(), String> {
        StateAccess::refresh_run_usage(self, run, seq)
    }

    /// Aggregates every Bot's usage in one pass over retained Runs.
    ///
    /// A Run belongs to a window by its start time, and its O(1) usage total
    /// contributes to that window. `since` is the earliest retained Run start.
    #[must_use]
    pub fn bot_usages(&self, now: Timestamp) -> HashMap<Id, BotUsage> {
        const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
        let seven_days = now.as_microseconds().saturating_sub(7 * DAY_MICROS);
        let thirty_days = now.as_microseconds().saturating_sub(30 * DAY_MICROS);
        let mut usages: HashMap<Id, BotUsage> = HashMap::new();
        for run in self.runs.values() {
            let Some(started) = run.started_at else {
                continue;
            };
            let usage = usages.entry(run.bot).or_default();
            usage.since = Some(usage.since.map_or(started, |since| since.min(started)));
            let run_usage = self.run_usage(run.id);
            usage.total += run_usage;
            let started = started.as_microseconds();
            if started <= now.as_microseconds() && started >= thirty_days {
                usage.last_30_days += run_usage;
                if started >= seven_days {
                    usage.last_7_days += run_usage;
                }
            }
        }

        usages
    }

    /// Aggregates one Bot's usage from the Runs the projection still retains.
    #[must_use]
    pub fn bot_usage(&self, bot: Id, now: Timestamp) -> BotUsage {
        self.bot_usages(now).remove(&bot).unwrap_or_default()
    }

    /// Returns the plan one plan call recorded, when the record kept it.
    ///
    /// The list is keyed by the run, the step, and the call's identifier, so a
    /// replay returns the tool result the Model read instead of running the
    /// call again.
    #[must_use]
    pub fn plan_write(&self, run: Id, step: u32, call: &str) -> Option<&[PlanEntry]> {
        self.plan_writes
            .get(&(run, step, call.to_owned()))
            .map(Vec::as_slice)
    }

    /// Releases replay-only state left by snapshots written before Run cleanup.
    ///
    /// Calling this after snapshot and tail replay makes an old snapshot agree
    /// with a full replay without changing the snapshot format. Active Runs
    /// keep their recovery inputs, and repeated calls are harmless.
    pub fn prune_finished_replay_state(&mut self) {
        let finished = self
            .runs
            .iter()
            .filter_map(|(run, view)| view.status.is_terminal().then_some(*run))
            .collect::<Vec<_>>();
        for run in finished {
            StateAccess::release_finished_replay_state(self, run);
        }
    }

    /// Returns the recovery replies retained for an unfinished run.
    ///
    /// A finished run has no entries here; its retained [`super::RunView`]
    /// carries the history a reader opens.
    #[must_use]
    pub fn run_replies(&self, run: Id) -> &[RunReply] {
        self.replies.get(&run).map_or(&[], Vec::as_slice)
    }

    /// Returns the Messages that steered a Run and that no recorded reply has
    /// consumed yet, in the record's order.
    ///
    /// The finish guard and the next Model request both read this one list, so
    /// a steer that raced a final answer is never lost and a restart rebuilds
    /// the same input.
    #[must_use]
    pub fn unconsumed_steers(&self, run: Id) -> Vec<Id> {
        let Some(steered) = self.run_steers.get(&run) else {
            return Vec::new();
        };
        let consumed: std::collections::HashSet<Id> = self
            .run_replies(run)
            .iter()
            .flat_map(|reply| reply.consumed_steers.iter().copied())
            .collect();
        steered
            .iter()
            .copied()
            .filter(|message| !consumed.contains(message))
            .collect()
    }

    /// Returns whether the Run may end now.
    ///
    /// Live completion and recovery both read this guard under the Bot's
    /// gate: a Run with a steer the Model has not read continues instead of
    /// writing its end.
    #[must_use]
    pub fn can_finish_run(&self, run: Id) -> bool {
        // A finished Subagent does not hold its parent open: the independent
        // delivery Run reports it if the parent finishes first.
        self.unconsumed_steers(run).is_empty()
    }

    /// Returns every finished Subagent Run of one Bot that no reply has read.
    ///
    /// The queue reconciles these into delivery Runs after a crash, after a
    /// parent finishes without reading them, and when a second child finishes
    /// while the first delivery waits.
    #[must_use]
    pub fn unconsumed_subagent_runs(&self, bot: Id) -> Vec<RunView> {
        let mut runs: Vec<RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.subagent.is_some()
                    && run.status.is_terminal()
                    && run.status != RunStatus::Cancelled
                    && !run.delivered
            })
            .cloned()
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Returns the finished Subagent Runs this Run has not read yet.
    ///
    /// A Subagent Run consumes nothing: its own answer is data for its parent.
    /// A parent Run sees every finished Subagent that acted for the same
    /// Conversation and User and that no main Run's reply has read.
    #[must_use]
    pub fn unconsumed_deliveries(&self, run: Id) -> Vec<RunView> {
        let Some(view) = self.runs.get(&run) else {
            return Vec::new();
        };
        if view.subagent.is_some() {
            return Vec::new();
        }
        // A Group Thread is its own Conversation: a Subagent spawned in one
        // Thread is never delivered to a Run in another. The Run records the
        // Thread it was queued under; Message history is cold, so a legacy Run
        // without a recorded Thread falls back to no Thread for both sides.
        let thread = view.thread_id;
        let mut deliveries: Vec<RunView> = self
            .runs
            .values()
            .filter(|child| {
                child.subagent.is_some()
                    && child.bot == view.bot
                    && child.chat == view.chat
                    && child.acting == view.acting
                    && child.thread_id == thread
                    && child.status.is_terminal()
                    && !child.delivered
            })
            .cloned()
            .collect();
        deliveries.sort_by_key(|child| child.seq);
        deliveries
    }

    /// Returns the runs of a Chat that still hold it: queued, running, or
    /// waiting, in the record's order.
    ///
    /// A finished or stopped run holds nothing.
    #[must_use]
    pub fn chat_active_runs(&self, chat: Id) -> Vec<&RunView> {
        StateAccess::chat_active_runs(self, chat)
    }

    /// Returns every active Run of a Chat, including Subagent Runs.
    ///
    /// An administrative end -- removing a Member, deleting a Group, or
    /// revoking a Grant -- must stop the child work too. The Chat's own view
    /// keeps using `chat_active_runs`, which follows the main lane only.
    #[must_use]
    pub fn chat_all_active_runs(&self, chat: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| run.chat == chat && run.status.is_active())
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Returns the runs of a Bot that wait in its queue or work, in the
    /// record's order. A waiting run (for an Approval, Question, Credential
    /// request, or screen wait) is not active: it does not hold the queue.
    #[must_use]
    pub fn active_runs(&self, bot: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.subagent.is_none()
                    && run.status.is_active()
                    && run.status != RunStatus::Waiting
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs
    }
}

impl State {
    /// Marks a run the current Space start recovered from an interruption.
    pub fn mark_recovered(&mut self, run: Id) {
        self.recovered_runs.insert(run);
    }

    /// Marks a run the current Space start recovered and whose pump must wait
    /// for the startup reconnect grace and stagger.
    pub fn mark_startup_recovered(&mut self, run: Id) {
        self.recovered_runs.insert(run);
        self.startup_recovered_runs.insert(run);
    }

    /// Marks a recovered Run as taken over by its live pump. The marker protects
    /// only the restart-to-pump handoff; after this point a dead pump is stale.
    pub fn clear_recovered(&mut self, run: Id) {
        self.recovered_runs.remove(&run);
        self.startup_recovered_runs.remove(&run);
    }

    /// Marks a recovered run that ends from its recorded final answer.
    pub fn mark_final_recovered(&mut self, run: Id) {
        self.recovered_runs.insert(run);
        self.final_recovered_runs.insert(run);
        self.startup_recovered_runs.remove(&run);
    }

    /// Returns whether a recovered run needs no Computer to finish.
    #[must_use]
    pub fn is_final_recovered(&self, run: Id) -> bool {
        self.final_recovered_runs.contains(&run)
    }

    /// Returns whether this Space start marked the run for the startup
    /// recovery wait.
    #[must_use]
    pub fn is_startup_recovered(&self, run: Id) -> bool {
        self.startup_recovered_runs.contains(&run)
    }

    /// Classifies how a Run is ready to continue (or fail) on its Bot's pump.
    #[must_use]
    pub fn resume_kind(&self, run: &RunView) -> Option<ResumeKind> {
        waits::classify_resume(self, run)
    }

    /// Returns whether this Space start recovered the run.
    #[must_use]
    pub fn is_recovering(&self, run: &RunView) -> bool {
        waits::is_recovering(self, run)
    }

    /// Returns whether a run may resume from a settled Approval, Question, or
    /// Credential request (distinct from interruption recovery).
    #[must_use]
    pub fn is_resumable(&self, run: &RunView) -> bool {
        waits::is_resumable(self, run)
    }

    /// Returns whether a run is ready to continue on its pump, either from a
    /// settled request wait or from recovery.
    #[must_use]
    pub fn ready_to_resume(&self, run: &RunView) -> bool {
        waits::ready_to_resume(self, run)
    }

    /// Returns the runs of one Bot that wait for the screen of one Computer,
    /// oldest first.
    ///
    /// A release wakes only the runs whose wait is for control: an unanswered
    /// takeover request is not woken, and a run that started on another
    /// Computer is not on this screen. A control wait an accepted takeover
    /// became is one of them.
    #[must_use]
    pub fn runs_waiting_for_control(&self, computer: Id, bot: Id) -> Vec<RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                self.screen_key(computer, run.bot) == self.screen_key(computer, bot)
                    && run.computer == Some(computer)
                    && run
                        .waiting
                        .as_ref()
                        .is_some_and(|wait| wait.reason == RunWaitReason::Control)
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs.into_iter().cloned().collect()
    }

    /// Returns the runs of one Bot whose takeover request the User accepted on
    /// one Computer and whose claim has not taken the screen, oldest first.
    #[must_use]
    pub fn accepted_takeovers(&self, computer: Id, bot: Id, user: Id) -> Vec<RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.acting == user
                    && run.computer == Some(computer)
                    && run.waiting.as_ref().is_some_and(|wait| {
                        wait.reason == RunWaitReason::ControlRequest
                            && wait.answer == Some(ControlAnswer::TakeControl)
                    })
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs.into_iter().cloned().collect()
    }

    /// Returns the run of one Bot whose accepted takeover request the User is
    /// withdrawing from one Computer, when there is one.
    #[must_use]
    pub fn accepted_takeover_of(&self, computer: Id, bot: Id, user: Id) -> Option<RunView> {
        self.accepted_takeovers(computer, bot, user)
            .into_iter()
            .next()
    }

    /// Returns whether a run resumed after a User held its screen and has not
    /// completed the step that observed it since.
    #[must_use]
    pub fn is_handoff_resume(&self, run: Id) -> bool {
        self.handoff_runs.contains(&run)
    }

    /// Returns whether the run recorded the observation a handoff resume
    /// needs: a successful built-in screenshot whose picture was recorded
    /// after the latest handoff resume.
    ///
    /// A resume clears the flag, so a picture taken before it never counts as
    /// the fresh look the User's work on the screen requires.
    #[must_use]
    pub fn observed_after_handoff(&self, run: Id) -> bool {
        self.handoff_observed.contains(&run)
    }

    pub fn screen_key(&self, computer: Id, bot: Id) -> (Id, Option<Id>) {
        StateAccess::screen_key(self, computer, bot)
    }

    /// Returns how many control transitions one screen has had.
    #[must_use]
    pub fn screen_generation(&self, computer: Id, bot: Id) -> u64 {
        StateAccess::screen_generation(self, computer, bot)
    }

    /// Returns whether one run must take a fresh screenshot before its next
    /// screen input.
    #[must_use]
    pub fn observation_required(&self, run: Id) -> bool {
        self.observation_required.contains(&run)
    }

    /// Records that one run must take a fresh screenshot before its next screen
    /// input.
    ///
    /// Dispatch calls this when it refuses a screen input whose screen changed
    /// hands. Repeating it for a later refusal changes nothing.
    pub fn require_observation(&mut self, run: Id) {
        self.observation_required.insert(run);
    }

    /// Binds the reply the Model request now begins to the observation the run
    /// holds, for the dispatch of that reply's calls.
    ///
    /// The run's last picture is the look the Model decides from. A run that
    /// never took one binds the generation its first request began at, and
    /// keeps that baseline across requests: asking the Model again does not
    /// look at a screen that changed hands. A successful built-in screenshot
    /// recorded at the screen's current generation ends a requirement to look
    /// again, and a picture from before a handoff is no fresh look.
    pub fn begin_decision(&mut self, run: Id, computer: Id, bot: Id) {
        let current = self.screen_generation(computer, bot);
        let observation = match self.run_observations.get(&run).copied() {
            Some(observed) => {
                if observed == current {
                    self.observation_required.remove(&run);
                }
                Some(observed)
            }
            // A screenshot the reply itself takes reaches the run's observation
            // only after the binding, so a picture-less run keeps the baseline
            // it started from until a picture exists.
            None => Some(
                self.run_decisions
                    .get(&run)
                    .copied()
                    .flatten()
                    .unwrap_or(current),
            ),
        };
        self.run_decisions.insert(run, observation);
    }

    /// Returns the observation one run's current Model decision was bound to.
    ///
    /// `None` is a decision the run had no picture for, and a run with no
    /// binding yet has none either.
    #[must_use]
    pub fn run_decision(&self, run: Id) -> Option<u64> {
        self.run_decisions.get(&run).copied().flatten()
    }

    /// The stored decision binding, including a present picture-less binding.
    pub fn run_decision_binding(&self, run: Id) -> Option<Option<u64>> {
        self.run_decisions.get(&run).copied()
    }

    /// Returns the event cursor of the reply recorded for one step, when it
    /// has one. A picture's action runs after its step's reply; comparing that
    /// cursor with a compaction boundary tells whether the picture predates
    /// the boundary.
    #[must_use]
    pub fn run_reply_seq(&self, run: Id, step: u32) -> Option<neha::seq::Seq> {
        self.reply_seqs.get(&(run, step)).copied()
    }

    /// Returns whether one run's last picture of its screen is older than the
    /// screen's current control generation.
    ///
    /// The comparison uses the observation the run's current Model decision was
    /// bound to, not the picture the reply itself may have taken. A control
    /// change after the binding moved the screen under the decision, so an
    /// input action the reply asks for must wait for a fresh look. A decision
    /// bound to no picture carries the generation its first request began at,
    /// so a handoff that happened while the Model prepared the reply is stale
    /// like any other.
    #[must_use]
    pub fn screen_observation_is_stale(&self, run: Id, computer: Id, bot: Id) -> bool {
        // A record written before decisions were bound falls back to the run's
        // last picture, which is the same value while no screenshot of the
        // reply has finished.
        let observed = self
            .run_decisions
            .get(&run)
            .copied()
            .flatten()
            .or_else(|| self.run_observations.get(&run).copied());
        observed.is_some_and(|observed| observed != self.screen_generation(computer, bot))
    }

    /// Returns whether one run's screen input must wait for a fresh observation.
    ///
    /// A run that owes a fresh screenshot refuses every screen input whatever
    /// the generation comparison says, until a new decision binds a successful
    /// built-in screenshot. Otherwise the run's decision must still match the
    /// screen's current generation.
    #[must_use]
    pub fn screen_input_is_stale(&self, run: Id, computer: Id, bot: Id) -> bool {
        self.observation_required(run) || self.screen_observation_is_stale(run, computer, bot)
    }

    /// Returns whether one step's reply was recorded before the handoff its
    /// run resumed from.
    ///
    /// Such a reply's Computer calls were chosen before the User changed the
    /// screen, so a resume of that step does not run them. A reply recorded
    /// after the handoff is the Model's post-handoff decision: the observation
    /// guard, not the handoff, decides what it may run.
    #[must_use]
    pub fn is_pre_handoff_reply(&self, run: Id, step: u32) -> bool {
        if !self.handoff_runs.contains(&run) {
            return false;
        }
        let Some(since) = self.handoff_since.get(&run) else {
            return true;
        };
        self.reply_seqs
            .get(&(run, step))
            .is_none_or(|seq| seq < since)
    }

    /// Returns the sentence a resumed run reads on its first request, without
    /// consuming it.
    #[must_use]
    pub fn resume_note(&self, run: Id) -> Option<&str> {
        self.resume_notes.get(&run).map(String::as_str)
    }

    /// Returns a run of one Bot that waits on a denied approval.
    #[must_use]
    pub fn denied_run(&self, bot: Id) -> Option<&RunView> {
        self.denied_run_in(bot, |_| true)
    }

    /// Returns the earliest Run of one Bot whose approval was denied and that
    /// the caller's lane accepts.
    ///
    /// A denial now resumes its Run, so a denied Run left Waiting is a record
    /// written before that rule (or one interrupted between the denial and its
    /// failure); the pump still ends it as the record says.
    #[must_use]
    pub fn denied_run_in(&self, bot: Id, keep: impl Fn(&RunView) -> bool) -> Option<&RunView> {
        self.runs
            .values()
            .filter(|run| {
                run.bot == bot && keep(run) && self.resume_kind(run) == Some(ResumeKind::Denied)
            })
            .min_by_key(|run| run.seq)
    }
}

#[cfg(test)]
mod quota_classification_tests {
    use super::legacy_error_code;

    #[test]
    fn recognizes_credits_and_legacy_usd_refusal_sentences() {
        assert_eq!(
            legacy_error_code(
                "I could not answer: your Account credits are exhausted (1,000 / 2,000 credits); check Credits in Console or switch to a Space or Personal Model"
            ),
            Some("quota_exceeded")
        );
        assert_eq!(
            legacy_error_code(
                "I could not answer: Account credits for this request are exhausted; check Credits in Console or switch to a Space or Personal Model"
            ),
            Some("quota_exceeded")
        );
        assert_eq!(
            legacy_error_code(
                "I could not answer: your Account's hosted access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator"
            ),
            Some("quota_exceeded")
        );
        // Legacy records written before the currency-free migration still classify.
        assert_eq!(
            legacy_error_code(
                "I could not answer: your Account Deployment credit is exhausted ($1.00 / $2.00); check Billing in Console or switch to a Space or Personal Model"
            ),
            Some("quota_exceeded")
        );
        assert_eq!(
            legacy_error_code(
                "I could not answer: this Space's Deployment hosted Model credit is exhausted ($1.00 / $2.00); ask your Deployment Operator for more credit or switch to a Space or Personal Model"
            ),
            Some("quota_exceeded")
        );
        assert_eq!(legacy_error_code("unrelated network error"), None);
    }
}
