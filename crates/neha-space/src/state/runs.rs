//! How Run, Action, and ScreenControl events project a Bot's work.
//!
//! A Run is queued, started, stepped, waited, resumed, and finished here. Its
//! Actions and the screen control that pauses or releases it are part of the
//! same record: the projection keeps the Run's pinned Computer and access,
//! the calls and answers a resume replays, and the Chat or Group view that
//! follows the work.

use neha::record::{
    ActionFinished, ActionStarted, Author, Event, RunAccess, RunContext, RunFinished, RunPlanned,
    RunQueued, RunReply, RunResumed, RunStarted, RunSteered, RunStep, RunWaiting, ScreenControl,
};

use super::*;

/// Projects one `RunQueued` event into its Run and Conversation state.
pub(super) fn apply_queued(
    state: &mut State,
    event: &Event,
    data: RunQueued,
) -> Result<(), String> {
    let acting = event.acting.ok_or("a run names the User it acts for")?;
    if !state.bots.contains_key(&data.bot) {
        return Err("a queued run must belong to an existing Bot".to_owned());
    }
    if let Some(chat) = state.chats.get(&data.chat) {
        if chat.bot != data.bot || chat.owner != acting {
            return Err("a queued Chat run acts for its User with its Bot".to_owned());
        }
    } else if !state.can_act_in_conversation(data.chat, data.bot, acting) {
        return Err("a queued Group run needs a member and its Bot Access".to_owned());
    }
    if let Some(message) = state
        .messages
        .iter()
        .find(|message| message.id == data.message)
        && let Some(handoff) = &message.handoff
        && (data.command != handoff.command
            || !message.runs.contains(&data.run)
            || message.acting != event.acting
            || message.chat != data.chat
            || handoff.path.last() != Some(&data.bot))
    {
        return Err("a handoff Run keeps its Message, target, and command".to_owned());
    }
    if state.runs.contains_key(&data.run) {
        return Err("a run is queued once".to_owned());
    }
    if data.origin == neha::record::RunOrigin::StandingWork {
        let transfers_check_slot = data.standing_work.is_some_and(|work| {
            state.runs.values().any(|run| {
                run.quiet
                    && run.standing_work == Some(work)
                    && run.standing_scheduled_at == data.standing_scheduled_at
            })
        });
        if !transfers_check_slot {
            state.standing_admissions.push((data.run, event.at));
        }
    }
    state.runs.insert(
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
            standing_work: data.standing_work,
            quiet: data.quiet,
            standing_command: data.standing_command,
            standing_interval: data.standing_interval,
            standing_generation: data.standing_generation,
            standing_scheduled_at: data.standing_scheduled_at,
            standing_manual: data.standing_manual,
            standing_instruction: data.standing_instruction,
            session_time_zone: data.session_time_zone,
            message: data.message,
            seq: event.seq,
            started: None,
            started_at: None,
            status: RunStatus::Queued,
            budget_deadline: None,
            reply: None,
            usage: Some(Usage::default()),
            usage_seq: Seq::ZERO,
            error: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        },
    );
    state.begin_run(data.run);
    Ok(())
}

/// Projects one `RunStarted` event into its Run and Conversation state.
pub(super) fn apply_started(
    state: &mut State,
    event: &Event,
    data: RunStarted,
) -> Result<(), String> {
    let acting = event.acting.ok_or("a run names the User it acts for")?;
    let computer = state.bots.get(&data.bot).map(|bot| bot.computer);
    match state.runs.entry(data.run) {
        Entry::Occupied(mut run) => {
            run.get_mut().status = RunStatus::Running;
            run.get_mut().started = Some(event.seq);
            run.get_mut().started_at = Some(event.at);
            run.get_mut().computer = computer;
            run.get_mut().budget_deadline = data.budget_deadline;
        }
        // A record this version wrote before it queued runs holds only
        // the start event; it still creates the run it started.
        Entry::Vacant(run) => {
            run.insert(RunView {
                id: data.run,
                chat: data.chat,
                bot: data.bot,
                acting,
                command: data.command,
                settles_command: true,
                allow_silent: false,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                message: data.message,
                seq: event.seq,
                started: Some(event.seq),
                started_at: Some(event.at),
                status: RunStatus::Running,
                budget_deadline: data.budget_deadline,
                reply: None,
                usage: Some(Usage::default()),
                usage_seq: Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                computer,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
            });
        }
    }
    state.begin_run(data.run);
    Ok(())
}

/// Projects one `RunContext` event into its Run and Conversation state.
pub(super) fn apply_context(
    state: &mut State,
    _event: &Event,
    data: RunContext,
) -> Result<(), String> {
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a run context must belong to a queued run")?;
    if run.status != RunStatus::Queued {
        return Err("a run context is recorded before the run starts".to_owned());
    }
    run.cwd = Some(data.working_dir);
    run.cwd_writable = data.writable;
    Ok(())
}

/// Projects one `RunAccess` event into its Run and Conversation state.
pub(super) fn apply_access(
    state: &mut State,
    _event: &Event,
    data: RunAccess,
) -> Result<(), String> {
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a run's access must belong to a started run")?;
    if run.started.is_none() {
        return Err("a run's access is recorded after it starts".to_owned());
    }
    if run.access.is_some() {
        return Err("a run's access is recorded once".to_owned());
    }
    run.access = Some(AccessView {
        full_access: data.full_access,
        grants: data.grants,
        cwd_writable: data.cwd_writable,
    });
    Ok(())
}

/// Projects one `RunFinished` event into its Run and Conversation state.
pub(super) fn apply_finished(
    state: &mut State,
    event: &Event,
    data: RunFinished,
) -> Result<(), String> {
    state.recovered_runs.remove(&data.run);
    state.final_recovered_runs.remove(&data.run);
    // A token lives only while its run does.
    state.bot_tokens.retain(|_, token| token.run != data.run);
    // A finished run never resumes, so the per-call plan lists a
    // replay would read are dead weight: the run keeps the newest
    // list for `run_show`.
    state.plan_writes.retain(|(run, _, _), _| *run != data.run);
    state.release_finished_replay_state(data.run);
    state.record_run_finished_usage(data.run, data.usage);
    let projected_usage = Some(state.run_usage(data.run));
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a finished run must have started")?;
    run.status = data.status;
    run.reply = data.reply;
    run.usage = projected_usage;
    run.usage_seq = event.seq;
    let error = data.error.clone();
    run.error = data.error;
    run.approval = None;
    run.vault_request = None;
    run.question = None;
    run.waiting = None;
    for question in state
        .questions
        .values_mut()
        .filter(|question| question.run == data.run && question.pending())
    {
        question.closed = true;
    }
    // A finished run never resumes, so its live decision binding
    // and the screenshots it never finished are dead weight.
    state.run_decisions.remove(&data.run);
    if let Some(run) = state.runs.get(&data.run) {
        for action in &run.actions {
            state.screenshot_generations.remove(&action.id);
        }
    }
    state.resume_notes.remove(&data.run);
    standing::apply_run_finished(state, data.run, data.status, error.as_deref());
    super::board::apply_run_finished(state, data.run, data.status);
    state.handoff_runs.remove(&data.run);
    state.handoff_since.remove(&data.run);
    state.handoff_observed.remove(&data.run);
    state.observation_required.remove(&data.run);
    state.wait_skips.remove(&data.run);
    state.run_observations.remove(&data.run);
    state.reply_seqs.retain(|(run, _), _| *run != data.run);
    state.follow_run(data.run);
    Ok(())
}

/// Projects one `RunStep` event into its Run and Conversation state.
pub(super) fn apply_step(state: &mut State, event: &Event, data: RunStep) -> Result<(), String> {
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a step must belong to a started run")?;
    run.steps.push(StepView {
        index: data.step,
        usage: data.usage,
        tool_calls: data.tool_calls,
        skipped: data.skipped,
    });
    if state.record_run_step_usage(data.run, data.step, data.usage) {
        state.refresh_run_usage(data.run, event.seq);
    }
    // The step's own record now holds every skipped call, so the
    // interim list a wait recorded is no longer needed.
    state.wait_skips.remove(&data.run);
    // A guarded step that recorded the screenshot it needed is
    // the one step the guard covers: the next Model decision may
    // act on what it sees.
    if state.handoff_runs.contains(&data.run) && state.handoff_observed.remove(&data.run) {
        state.handoff_runs.remove(&data.run);
        state.handoff_since.remove(&data.run);
    }
    Ok(())
}

/// Projects one `ActionStarted` event into its Run and Conversation state.
pub(super) fn apply_action_started(
    state: &mut State,
    event: &Event,
    data: ActionStarted,
) -> Result<(), String> {
    // A script action carries the identity the Space dispatched,
    // resolved before it started. A call that never runs has none,
    // so it never consumes the first-run consent; a record written
    // before identities existed has none either.
    let acting = event.acting;
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("an action must belong to a started run")?;
    let group = state.groups.contains_key(&run.chat);
    run.once_grant = None;
    // The action start checkpoints the calls the step already
    // skipped before it: a restart before the step completes reads
    // them at their positions instead of matching their tools
    // against later actions.
    if !data.skipped.is_empty() {
        state.wait_skips.insert(data.run, data.skipped.clone());
    }
    if !group
        && let (Some(skill), Some(script), Some(acting)) = (data.skill, data.script.clone(), acting)
    {
        state.script_runs.insert((run.bot, acting, skill, script));
    }
    if !group && let (Some(server), Some(acting)) = (data.server, acting) {
        state
            .mcp_calls
            .insert((run.bot, acting, server, data.tool.clone()));
    }
    let screenshot = data.server.is_none() && tools::observes_screen(&data.tool, true);
    run.actions.push(ActionView {
        id: data.action,
        step: data.step,
        tool: data.tool,
        arguments: data.arguments.clone(),
        server: data.server,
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
    });
    // Every action carries the observation its reply was decided
    // from: a restart replays the binding the dispatch checks
    // against.
    state.run_decisions.insert(data.run, data.decision);
    // A screenshot shows the screen as it was when the action
    // started, so the generation it records is the one in force now
    // and not the one a later result lands at.
    if screenshot {
        let pair = run.computer.map(|computer| (computer, run.bot));
        if let Some(pair) = pair {
            let generation = state.screen_generation(pair.0, pair.1);
            state.screenshot_generations.insert(data.action, generation);
        }
    }
    Ok(())
}

/// Projects one `ActionFinished` event into its Run and Conversation state.
pub(super) fn apply_action_finished(
    state: &mut State,
    _event: &Event,
    data: ActionFinished,
) -> Result<(), String> {
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a finished action must belong to a started run")?;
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
    let recorded_image = data.image.is_some();
    action.image = data.image;
    // A fresh screenshot of the built-in tool, with the picture
    // the record keeps, is the observation a handoff resume asked
    // for: after it the run may act on what it sees. A failed
    // screenshot, and a server's tool that merely shares the name,
    // leave the guard on.
    let screenshot = data.server.is_none()
        && tools::observes_screen(&data.tool, recorded_image)
        && data.status == neha::record::ActionStatus::Succeeded;
    if screenshot && state.handoff_runs.contains(&data.run) {
        // The observation is recorded, but the reply that asked
        // the input without it is still running: the guard clears
        // when the step completes.
        state.handoff_observed.insert(data.run);
    }
    // The picture shows the screen as the generation it was taken
    // at holds it: a screenshot whose result lands after a control
    // change or resume keeps the look it took, so the change makes
    // it stale.
    let started_at = state.screenshot_generations.remove(&data.action);
    if screenshot && let Some(pair) = pair {
        let generation = started_at.unwrap_or_else(|| state.screen_generation(pair.0, pair.1));
        state.run_observations.insert(data.run, generation);
    }
    // The record says whether this action's refusal left the run
    // owing a fresh look, so a restart refuses every later screen
    // input until a new decision binds a screenshot.
    if data.observation_required {
        state.observation_required.insert(data.run);
    }
    Ok(())
}

/// Projects one `RunReply` event into its Run and Conversation state.
pub(super) fn apply_reply(state: &mut State, event: &Event, data: RunReply) -> Result<(), String> {
    let run = state
        .runs
        .get(&data.run)
        .ok_or("a reply must belong to a started run")?;
    let pair = run.computer.map(|computer| (computer, run.bot));
    // A reply consumes exactly the steered Messages the request read. The
    // record's own list decides the input a replay rebuilds, so a list that
    // names a Message the Run never steered, or a Message an earlier reply
    // already consumed, is not a state this Space can replay.
    if !data.consumed_steers.is_empty() {
        let steered = state
            .run_steers
            .get(&data.run)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let already: std::collections::HashSet<Id> = state
            .replies
            .get(&data.run)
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
    state.run_decisions.insert(data.run, data.decision);
    // A decision that bound the run's last picture while the screen
    // still stood at that picture's generation is the fresh look a
    // refused input asked for. A handoff between that decision and
    // the reply keeps the requirement on: the reply acted on a
    // screen the User changed.
    if let Some(pair) = pair
        && let Some(observed) = state.run_observations.get(&data.run).copied()
        && data.decision == Some(observed)
        && observed == state.screen_generation(pair.0, pair.1)
    {
        state.observation_required.remove(&data.run);
    }
    state.reply_seqs.insert((data.run, data.step), event.seq);
    if state.record_run_reply_usage(data.run, data.step, data.usage) {
        state.refresh_run_usage(data.run, event.seq);
    }
    state.replies.entry(data.run).or_default().push(data);
    Ok(())
}

/// Projects one `RunSteered` event into its Run's pending input.
///
/// The projection is strict about identity and ownership: the Run must exist
/// and still be working, its acting User must be the author, and the Message
/// must be that User's Message in the Run's Conversation. The write path
/// checks the same rules against the Bot's one active Run.
pub(super) fn apply_steered(
    state: &mut State,
    event: &Event,
    data: RunSteered,
) -> Result<(), String> {
    let Author::User(sender) = event.author else {
        return Err("a steer is written by the User it came from".to_owned());
    };
    let run = state
        .runs
        .get(&data.run)
        .ok_or("a steer must belong to an existing Run")?;
    if run.status != RunStatus::Running {
        return Err("a steer joins only a working Run".to_owned());
    }
    if run.acting != sender {
        return Err("a steer names the User its Run acts for".to_owned());
    }
    let message = state
        .messages
        .iter()
        .find(|message| message.id == data.message)
        .ok_or("a steer names a recorded Message")?;
    if message.chat != run.chat || message.author != Author::User(sender) {
        return Err("a steer's Message belongs to its Run and its User".to_owned());
    }
    let steers = state.run_steers.entry(data.run).or_default();
    if steers.contains(&data.message) {
        return Err("a Message steers a Run once".to_owned());
    }
    steers.push(data.message);
    Ok(())
}

/// Projects one `RunWaiting` event into its Run and Conversation state.
pub(super) fn apply_waiting(
    state: &mut State,
    event: &Event,
    data: RunWaiting,
) -> Result<(), String> {
    let (author, acting) = (event.author, event.acting);
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a wait must belong to a started run")?;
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
    match data.answer {
        None => {
            if run.status != RunStatus::Running || run.waiting.is_some() {
                return Err("a working run stands aside once".to_owned());
            }
            run.waiting = Some(RunWaitView {
                reason: data.reason,
                text: data.text,
                answer: None,
                request: data.request,
            });
            run.status = RunStatus::Waiting;
        }
        Some(TakeoverAnswer::NotNow) => {
            // The User declined, or withdrew an acceptance. The
            // request is answered, and the resume event that
            // follows clears the wait.
            let Some(waiting) = run.waiting.as_mut() else {
                return Err("a declined takeover answers a request".to_owned());
            };
            if waiting.reason != RunWaitReason::Takeover
                || waiting.answer == Some(TakeoverAnswer::NotNow)
            {
                return Err("only an answered takeover request is declined".to_owned());
            }
            if waiting.request != data.request {
                return Err("a decline answers the request it names".to_owned());
            }
            waiting.answer = Some(TakeoverAnswer::NotNow);
            run.status = RunStatus::Running;
        }
        Some(TakeoverAnswer::TakeControl) => {
            if data.reason == RunWaitReason::Control {
                // The User's claim took the screen: the accepted
                // request becomes a wait for that screen. An old
                // record converted the wait at the answer itself,
                // with no request and no second event.
                let Some(waiting) = run.waiting.as_mut() else {
                    return Err("an accepted takeover answers a request".to_owned());
                };
                if waiting.reason != RunWaitReason::Takeover
                    || waiting.answer == Some(TakeoverAnswer::NotNow)
                {
                    return Err("only an accepted takeover becomes a wait for control".to_owned());
                }
                if waiting.request != data.request {
                    return Err("a claim names the request it answers".to_owned());
                }
                waiting.reason = RunWaitReason::Control;
                waiting.text = None;
                waiting.answer = Some(TakeoverAnswer::TakeControl);
                run.status = RunStatus::Waiting;
            } else {
                // The User accepted: the request stays answerable
                // and visible until a claim for that User takes
                // the screen.
                let Some(waiting) = run.waiting.as_mut() else {
                    return Err("an accepted takeover answers a request".to_owned());
                };
                if waiting.reason != RunWaitReason::Takeover || waiting.answer.is_some() {
                    return Err("only an unanswered takeover request is accepted".to_owned());
                }
                if waiting.request != data.request {
                    return Err("an answer names the request it answers".to_owned());
                }
                waiting.answer = Some(TakeoverAnswer::TakeControl);
                run.status = RunStatus::Waiting;
            }
        }
    }
    // The wait records the calls its step skipped before it, so
    // the resume reads them at their positions.
    if !data.skipped.is_empty() {
        state.wait_skips.insert(data.run, data.skipped.clone());
    }
    // The Bot's wait parks the reply its screen-input calls belong
    // to, so a resume rechecks the screen against the observation
    // the Model decided from.
    if bot_wait {
        state.run_decisions.insert(data.run, data.decision);
    }
    let waiting = state
        .runs
        .get(&data.run)
        .is_some_and(|run| run.status == RunStatus::Waiting);
    super::board::apply_run_waiting(state, data.run, waiting);
    state.follow_run(data.run);
    Ok(())
}

/// Projects one `RunResumed` event into its Run and Conversation state.
pub(super) fn apply_resumed(
    state: &mut State,
    event: &Event,
    data: RunResumed,
) -> Result<(), String> {
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a resume must belong to a started run")?;
    if !matches!(event.author, Author::Bot(bot) if bot == run.bot)
        || event.acting != Some(run.acting)
    {
        return Err("a resume is written by the run's Bot acting for its User".to_owned());
    }
    let Some(waiting) = run.waiting.clone() else {
        return Err("a resumed run stood aside".to_owned());
    };
    let fits = match data.reason {
        RunResumeReason::Control => {
            waiting.reason == RunWaitReason::Control && waiting.answer.is_none()
        }
        RunResumeReason::TakeoverAccepted => {
            waiting.reason == RunWaitReason::Control
                && waiting.answer == Some(TakeoverAnswer::TakeControl)
        }
        RunResumeReason::TakeoverDeclined => {
            waiting.reason == RunWaitReason::Takeover
                && waiting.answer == Some(TakeoverAnswer::NotNow)
        }
    };
    if !fits {
        return Err("a resume names the wait it ends".to_owned());
    }
    run.waiting = None;
    run.status = RunStatus::Running;
    // The resumed run continues through the interrupted-run path:
    // the pump must pick it up, and its first request reads the
    // sentence the resume recorded.
    state.recovered_runs.insert(data.run);
    state.resume_notes.insert(data.run, data.instruction);
    // A User gave a screen back: the run must look again before
    // it acts on what it sees.
    if matches!(
        data.reason,
        RunResumeReason::Control | RunResumeReason::TakeoverAccepted
    ) {
        state.handoff_runs.insert(data.run);
        state.handoff_since.insert(data.run, event.seq);
        state.handoff_observed.remove(&data.run);
        // A resume moves no generation of its own: the claim,
        // release, expiry, or move that ended the control already
        // counted it, and the Computer heard that count with the
        // control notice. The worker and the Space therefore judge
        // every action against the same number.
    }
    state.follow_run(data.run);
    Ok(())
}

/// Records the screen generation change used to assess screenshot freshness.
pub(super) fn apply_screen_control(
    state: &mut State,
    _event: &Event,
    data: ScreenControl,
) -> Result<(), String> {
    // Who holds a screen's keyboard and mouse is the live state of
    // the screens, which the Space keeps while a viewer is
    // connected. What a replayed projection needs is how many
    // control transitions the screen has had: a picture a run took
    // before one shows a screen a User has changed since.
    let pair = match data.action {
        ScreenControlAction::Moved => state
            .screen_moved_from
            .get(&data.bot)
            .copied()
            .map(|from| (from, data.bot)),
        ScreenControlAction::Claimed
        | ScreenControlAction::Released
        | ScreenControlAction::Expired => {
            state.bots.get(&data.bot).map(|bot| (bot.computer, bot.id))
        }
    };
    if let Some(pair) = pair {
        let key = state.screen_key(pair.0, pair.1);
        *state.screen_generations.entry(key).or_default() += 1;
    }
    Ok(())
}

/// Projects one `RunPlanned` event into its Run and Conversation state.
pub(super) fn apply_planned(
    state: &mut State,
    event: &Event,
    data: RunPlanned,
) -> Result<(), String> {
    // Every check runs before anything changes: a refused event
    // leaves the projection exactly as it was.
    let run = state
        .runs
        .get(&data.run)
        .ok_or("a plan write must belong to an existing run")?;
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
    let asked = state.replies.get(&data.run).is_some_and(|replies| {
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
        .plan_writes
        .contains_key(&(data.run, data.step, data.call.clone()))
    {
        return Err("a plan write is recorded once".to_owned());
    }
    state
        .plan_writes
        .insert((data.run, data.step, data.call), data.entries.clone());
    let Some(run) = state.runs.get_mut(&data.run) else {
        return Err("a plan write must belong to an existing run".to_owned());
    };
    run.plan = data.entries;
    let chat = run.chat;
    state.project_chat_view(chat);
    Ok(())
}

impl State {
    /// Returns whether a Run has handed work to another Bot and may end silently.
    #[must_use]
    pub fn run_may_finish_silently(&self, run: Id) -> bool {
        self.messages
            .iter()
            .any(|message| message.run == Some(run) && message.handoff.is_some())
    }

    /// Records one billed Model reply. Retries are distinct calls even when
    /// they share a step number.
    pub(crate) fn record_run_reply_usage(
        &mut self,
        run: Id,
        step: u32,
        usage: Option<Usage>,
    ) -> bool {
        let Some(usage) = usage else {
            return false;
        };
        let recorded = self.run_usage.entry(run).or_default();
        recorded.total += usage;
        recorded.replies.insert(step);
        true
    }

    /// Records a legacy RunStep that has no billed reply of its own.
    pub(crate) fn record_run_step_usage(
        &mut self,
        run: Id,
        step: u32,
        usage: Option<Usage>,
    ) -> bool {
        let Some(usage) = usage else {
            return false;
        };
        let recorded = self.run_usage.entry(run).or_default();
        if recorded.replies.contains(&step) || !recorded.steps.insert(step) {
            return false;
        }
        recorded.total += usage;
        true
    }

    /// Adds usage a terminal event reports for calls with no reply or step event,
    /// such as a Provider stream that failed before its reply was recorded.
    pub(crate) fn record_run_finished_usage(&mut self, run: Id, usage: Option<Usage>) -> bool {
        let total = self.finished_usage(run, usage);
        let changed = total != self.run_usage(run);
        self.run_usage.entry(run).or_default().total = total;
        changed
    }

    /// Returns the authoritative total a terminal event should report.
    pub(crate) fn finished_usage(&self, run: Id, terminal: Option<Usage>) -> Usage {
        let Some(terminal) = terminal else {
            return self.run_usage(run);
        };
        self.run_usage(run) + unrecorded_usage(terminal, self.run_usage(run))
    }

    /// Returns the deduplicated usage of one Run's recorded Model calls.
    #[must_use]
    pub fn run_usage(&self, run: Id) -> Usage {
        self.run_usage
            .get(&run)
            .map_or_else(Usage::default, |usage| usage.total)
    }

    /// Refreshes the Run view's usage from the same deduplicated ledger.
    pub(crate) fn refresh_run_usage(&mut self, run: Id, seq: Seq) {
        let usage = self.run_usage(run);
        if let Some(view) = self.runs.get_mut(&run) {
            view.usage = Some(usage);
            view.usage_seq = seq;
        }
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

    /// Releases the recovery-only inputs retained for one finished Run.
    ///
    /// Every production writer holds the Bot gate and rechecks that the Run is
    /// active before appending: `RunLog::record` writes replies and
    /// record-operation answers, and the locked `dispatch::send` path writes
    /// steers. They cannot refill these maps after the end; replay still relies
    /// on the record's order.
    pub(crate) fn release_finished_replay_state(&mut self, run: Id) {
        self.replies.remove(&run);
        self.run_steers.remove(&run);
        self.vault_answers
            .retain(|(run_id, _, _), _| *run_id != run);
        self.memory_answers
            .retain(|(run_id, _, _), _| *run_id != run);
    }

    /// Releases replay-only state left by snapshots written before Run cleanup.
    ///
    /// Calling this after snapshot and tail replay makes an old snapshot agree
    /// with a full replay without changing the snapshot format. Active Runs
    /// keep their recovery inputs, and repeated calls are harmless.
    pub(crate) fn prune_finished_replay_state(&mut self) {
        let finished = self
            .runs
            .iter()
            .filter_map(|(run, view)| {
                matches!(
                    view.status,
                    RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
                )
                .then_some(*run)
            })
            .collect::<Vec<_>>();
        for run in finished {
            self.release_finished_replay_state(run);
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
        self.unconsumed_steers(run).is_empty()
    }

    /// Returns the runs of a Chat that still hold it: queued, running, or
    /// waiting, in the record's order.
    ///
    /// A finished or stopped run holds nothing.
    #[must_use]
    pub fn chat_active_runs(&self, chat: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.chat == chat
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .collect();
        runs.sort_by_key(|run| run.seq);

        runs
    }

    /// Returns the runs of a Bot that wait in its queue or work, in the
    /// record's order. A run waiting for an approval is not active: it does
    /// not hold the queue.
    #[must_use]
    pub fn active_runs(&self, bot: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.bot == bot && matches!(run.status, RunStatus::Queued | RunStatus::Running)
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

    /// Marks a recovered run that ends from its recorded final answer.
    pub fn mark_final_recovered(&mut self, run: Id) {
        self.recovered_runs.insert(run);
        self.final_recovered_runs.insert(run);
    }

    /// Returns whether a recovered run needs no Computer to finish.
    #[must_use]
    pub fn is_final_recovered(&self, run: Id) -> bool {
        self.final_recovered_runs.contains(&run)
    }

    /// Returns whether this Space start recovered the run.
    #[must_use]
    pub fn is_recovering(&self, run: &RunView) -> bool {
        run.status == RunStatus::Running && self.recovered_runs.contains(&run.id)
    }

    /// Returns whether a run may resume: its approval was allowed or expired,
    /// the approved action has not started, and the step it waits in has not
    /// completed; its credential request was saved or expired and the record
    /// does not hold the answer yet; or its Question was answered or expired.
    ///
    /// An answer the run stood aside under no longer selects the approval
    /// path: the wait recorded its call as skipped, and the step's own record
    /// keeps that skip once `RunStep` removed the wait's interim list. The run
    /// then continues through the handoff recovery like any other resume of
    /// that wait, and a later start never dispatches the approved action.
    #[must_use]
    pub fn is_resumable(&self, run: &RunView) -> bool {
        run.status == RunStatus::Running
            && (self.resumable_vault_request(run.id).is_some()
                || self.resumable_question(run.id).is_some()
                || self.latest_approval(run.id).is_some_and(|approval| {
                    (approval.decided == Some(true) || approval.expired)
                        && !run
                            .actions
                            .iter()
                            .any(|action| action.id == approval.action)
                        && !run.steps.iter().any(|step| step.index == approval.step)
                        && (approval.expired
                            || !self.wait_skips.get(&run.id).is_some_and(|skipped| {
                                skipped
                                    .iter()
                                    .any(|skip| skip.answers(approval.index, &approval.call))
                            }))
                }))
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
                        wait.reason == RunWaitReason::Takeover
                            && wait.answer == Some(TakeoverAnswer::TakeControl)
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

    pub(crate) fn screen_key(&self, computer: Id, bot: Id) -> (Id, Option<Id>) {
        let shared = self
            .computers
            .get(&computer)
            .is_some_and(|view| view.kind == "local");
        (computer, (!shared).then_some(bot))
    }

    /// Returns how many control transitions one screen has had.
    #[must_use]
    pub fn screen_generation(&self, computer: Id, bot: Id) -> u64 {
        self.screen_generations
            .get(&self.screen_key(computer, bot))
            .copied()
            .unwrap_or(0)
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

    /// Takes the sentence a resumed run reads on its first request.
    pub fn take_resume_note(&mut self, run: Id) -> Option<String> {
        self.resume_notes.remove(&run)
    }

    /// Returns a run of one Bot whose approved action has not started yet.
    ///
    /// Such a run is ready to resume; see [`State::is_resumable`].
    #[must_use]
    pub fn resumable_run(&self, bot: Id) -> Option<&RunView> {
        self.runs
            .values()
            .filter(|run| run.bot == bot && self.is_resumable(run))
            .min_by_key(|run| run.seq)
    }

    /// Returns a run of one Bot that waits on a denied approval.
    #[must_use]
    pub fn denied_run(&self, bot: Id) -> Option<&RunView> {
        self.runs
            .values()
            .filter(|run| run.bot == bot && run.status == RunStatus::Waiting)
            .filter(|run| {
                self.latest_approval(run.id)
                    .is_some_and(|approval| approval.decided == Some(false))
            })
            .min_by_key(|run| run.seq)
    }
}
