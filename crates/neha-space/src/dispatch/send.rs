//! The Message transactions: the User send and the Bot handoff.
//!
//! A User send validates the caller against the Conversation, resolves its
//! Bot targets, takes the Group and Bot locks in the order the queue expects,
//! plans the Runs it starts, and records the Message and those Runs in one
//! transaction. The Conversation rules live in [`crate::conversation`]; the
//! Run placement lives in [`crate::run::admission`].
//!
//! A Bot handoff records one Bot Message that starts a Run for another Bot in
//! the same Group. It keeps the token's two liveness checks, the Group and
//! both Bot gates, the chain root/path/hop rules, and the silent finish a
//! handing-off source may use.
//!
//! Both still reach the command shell for the append and replay seams and for
//! the context the surface builds. The shell moves out of `commands` in a
//! later stage; the Conversation and Run plans no longer do.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, GroupBotSubscription, GroupMemberRef, GroupRole, InFlightMode,
};
use neha::surface::{DispatchTarget, MessageSend, MessageSendResult};
use serde_json::{Value, json};

use crate::commands::{
    CommandContext, GroupLocks, Outcome, append, append_confirming, ensure_bot_token_live,
    existing, existing_outcome, json_error, message_bot, recorded_outcome,
};
use crate::conversation::access::{
    require_group_file, require_readable_conversation, require_reply,
};
use crate::conversation::drafts::MessageDraft;
use crate::conversation::route::{GroupRoute, resolve_group_route};
use crate::dispatch::locks::LockPlan;
use crate::identity::Account;
use crate::run::admission::{self, NewRun};
use crate::runs::RunQueue;
use crate::server::ApiError;
use crate::state::{QuestionView, RunStatus, RunView, State};
use crate::store::Store;

/// Sends one User Message to its Chat or Group and starts the Runs it names.
pub(crate) async fn message_send(
    context: &CommandContext<'_>,
    account: &Account,
    session: Id,
    command_id: Id,
    fingerprint: String,
    arguments: MessageSend,
) -> Result<Outcome, ApiError> {
    if !context.delegated_member_active(account.id).await? {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        let sender = record
            .result
            .as_ref()
            .and_then(|result| result.get("sender"))
            .and_then(Value::as_str)
            .and_then(|sender| sender.parse::<Id>().ok());
        if sender.is_some() {
            if sender != Some(account.id) {
                return Err(ApiError::idempotency_conflict(
                    "the command belongs to another Account",
                ));
            }
            return existing_outcome(context.store, command_id, record).await;
        }
        context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .reads_chat(arguments.chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
        return existing_outcome(context.store, command_id, record).await;
    }
    if arguments.file.is_none() && arguments.text.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Message needs text or a File"));
    }
    let is_group = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .groups
        .contains_key(&arguments.chat);
    if is_group && arguments.cwd.is_some() {
        return Err(ApiError::invalid_argument(
            "a Group send cannot name a working directory yet",
        ));
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        require_readable_conversation(&state, arguments.chat, account.id)?;
        if is_group
            && !state
                .group_role(arguments.chat, account.id)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden("a Group reader cannot post"));
        }
    }
    if is_group && let Some(file) = arguments.file {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        require_group_file(&state, arguments.chat, file)?;
    }
    if !is_group && (!arguments.mentions.is_empty() || arguments.all_bots) {
        return Err(ApiError::invalid_argument(
            "a Chat send names no Group address",
        ));
    }
    if let Some(reply) = arguments.reply_to {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        require_reply(&state, arguments.chat, reply)?;
    }
    let initial_bots = if is_group {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        resolve_group_route(&state, arguments.chat, account.id, &arguments)?.bots
    } else {
        let bot = message_bot(context.state, arguments.chat, account.id, arguments.file)?;
        vec![bot.id]
    };
    let intended_thread = if is_group {
        context.state.lock().ok().and_then(|state| {
            arguments.reply_to.and_then(|reply| {
                state
                    .messages
                    .iter()
                    .find(|message| message.id == reply && message.chat == arguments.chat)
                    .and_then(|message| message.thread_id)
            })
        })
    } else {
        None
    };
    let mut question_candidates;
    let mut lock_bots;
    let mut plan;
    let mut retries = 0;
    loop {
        question_candidates = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            pending_question_candidates(&state, arguments.chat, account.id, intended_thread)
        };
        let answer_bots: HashSet<Id> = question_candidates
            .iter()
            .map(|(question, _)| question.bot)
            .collect();
        lock_bots = initial_bots.clone();
        lock_bots.extend(answer_bots.iter().copied());
        lock_bots.sort_unstable();
        lock_bots.dedup();
        #[cfg(feature = "test-support")]
        for bot in &answer_bots {
            crate::commands::question_pause::before_gate(*bot).await;
        }
        plan = LockPlan::new();
        if is_group {
            plan.lock_group(context.groups, arguments.chat).await;
        }
        for bot in &lock_bots {
            plan.admit(context.runs, *bot).await;
        }
        for bot in &lock_bots {
            plan.gate(context.runs, *bot).await;
        }
        if is_group {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            if !state
                .group_role(arguments.chat, account.id)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
            {
                return Err(ApiError::forbidden("a Group reader cannot post"));
            }
        }
        let current = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            pending_question_candidates(&state, arguments.chat, account.id, intended_thread)
        };
        let changed = question_candidates
            .iter()
            .map(|(question, _)| question.question)
            .ne(current.iter().map(|(question, _)| question.question));
        if !changed {
            break;
        }
        // A wait was answered and its Run immediately asked another Question
        // while this Message waited for the gates. Release the now-stale lock
        // set and retry against the current pending Questions.
        plan.release();
        retries += 1;
        if retries >= 8 {
            return Err(ApiError::internal(
                "Questions kept changing while the Message waited",
            ));
        }
        tokio::task::yield_now().await;
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        plan.release();
        let sender = record
            .result
            .as_ref()
            .and_then(|result| result.get("sender"))
            .and_then(Value::as_str)
            .and_then(|sender| sender.parse::<Id>().ok());
        if sender.is_some() {
            if sender != Some(account.id) {
                return Err(ApiError::idempotency_conflict(
                    "the command belongs to another Account",
                ));
            }
            return existing_outcome(context.store, command_id, record).await;
        }
        context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .reads_chat(arguments.chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
        return existing_outcome(context.store, command_id, record).await;
    }
    // The admit lock makes this the Bot's final Computer for the start event.
    // A queued run checks the same capability again when it actually starts.
    // Global lock order: Bot admit, then Computer assignments. The lock plan
    // above already holds every Bot admit needed for this send.
    let _assignment = if !is_group && arguments.cwd.is_some() {
        Some(context.computer_assignments.lock().await)
    } else {
        None
    };
    let cwd = if let Some(requested) = arguments.cwd.as_deref() {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .bots
            .get(&initial_bots[0])
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = state
            .computers
            .get(&bot.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        let access = context
            .links
            .access_capabilities(computer.id)
            .unwrap_or(crate::computer_link::AccessCapabilities::UNSUPPORTED);
        if access.path_style == neha::folder::PathStyle::Posix && requested.trim().is_empty() {
            None
        } else {
            if !access.supports_cwd {
                return Err(ApiError::invalid_argument(if computer.kind == "hosted" {
                    "a Hosted Computer works only in its Workspace"
                } else {
                    "this Computer does not support a run working directory"
                }));
            }
            Some(admission::working_directory(requested, access.path_style)?)
        }
    } else {
        None
    };
    if cwd.is_some() && arguments.cwd_writable != Some(true) {
        return Err(ApiError::invalid_argument(
            "a run with a working directory needs cwd_writable true; upgrade the client",
        ));
    }
    #[cfg(feature = "test-support")]
    crate::commands::test_support::send_pause::before_append(command_id).await;

    let route = if is_group {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        {
            let route = resolve_group_route(&state, arguments.chat, account.id, &arguments)?;
            if route.bots != initial_bots {
                return Err(ApiError::invalid_argument("the Group changed; try again"));
            }
            route
        }
    } else {
        message_bot(context.state, arguments.chat, account.id, arguments.file)?;
        GroupRoute {
            bots: initial_bots.clone(),
            mentions: Vec::new(),
            all_bots: false,
        }
    };

    // A candidate cloned before the gates may have been answered by another
    // device while this command waited. Only still-pending Questions are
    // answered here; a lost candidate falls back to its Bot's normal route.
    let question_candidates = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        question_candidates
            .into_iter()
            .filter(|(question, _)| {
                state.question(question.question).is_some_and(|current| {
                    current.pending()
                        && state.runs.get(&question.run).is_some_and(|run| {
                            run.status == RunStatus::Waiting
                                && run.question == Some(question.question)
                        })
                })
            })
            .collect::<Vec<_>>()
    };
    let answer_bots: HashSet<Id> = question_candidates
        .iter()
        .map(|(question, _)| question.bot)
        .collect();
    let routing_bots: Vec<Id> = route
        .bots
        .iter()
        .copied()
        .filter(|bot| !answer_bots.contains(bot))
        .collect();

    let mut drafts = Vec::new();
    let mut positions = BTreeMap::new();
    let mut question_answers = Vec::new();
    let mut queue_bots = Vec::new();
    let mut steered_runs: BTreeMap<Id, Id> = BTreeMap::new();
    let session_time_zone = context.presence.time_zone(account.id, session);
    // A User Message joins the Bot's one working Run when the User's mode is
    // steer and that Run is this Conversation's and this User's. A send that
    // names its own working directory starts its own Run: a steer cannot
    // change where an active Run works.
    let effective_mode = arguments.in_flight_mode.unwrap_or_else(|| {
        context.state.lock().map_or_else(
            |_| InFlightMode::default(),
            |state| state.in_flight_mode(account.id),
        )
    });
    let may_steer = effective_mode == InFlightMode::Steer && cwd.is_none();
    for bot in &routing_bots {
        let steered = if may_steer {
            context.runs.active_run(*bot).filter(|run| {
                context.state.lock().is_ok_and(|state| {
                    state.runs.get(run).is_some_and(|run| {
                        run.chat == arguments.chat
                            && run.acting == account.id
                            && run.status == RunStatus::Running
                            // A quiet Watcher check posts nothing; a Message
                            // in the Chat neither joins nor interrupts it.
                            && !run.quiet
                            && (!is_group
                                || intended_thread.is_some_and(|thread| {
                                    state
                                        .messages
                                        .iter()
                                        .find(|message| message.id == run.message)
                                        .is_some_and(|message| message.thread_id == Some(thread))
                                }))
                    })
                })
            })
        } else {
            None
        };
        if let Some(run) = steered {
            steered_runs.insert(*bot, run);
            continue;
        }
        queue_bots.push(*bot);
        let position = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            admission::queue_position(&state, *bot)?
        };
        positions.insert(*bot, position);
    }

    let mut question_expiries = Vec::new();
    for (question, run) in question_candidates {
        let due = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            crate::expiry::due_request(
                &state,
                &context.expiry,
                crate::expiry::ExpiryKind::Question,
                question.question,
            )
        };
        if let Some(due) = due {
            question_expiries.push(due);
            continue;
        }
        let answer_text = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.message_text(&arguments.text, arguments.file)
        };
        question_answers.push((question, run, answer_text));
    }

    let message_at = drafts.len();
    let message = Id::new();
    let mut run_ids = Vec::new();
    let mut queued = BTreeMap::new();
    for bot in &queue_bots {
        let run = Id::new();
        run_ids.push(run);
        queued.insert(*bot, (run, positions[bot]));
        let allow_silent = is_group
            && arguments.reply_to.is_none()
            && context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?
                .bot_subscription(arguments.chat, *bot)
                == Some(GroupBotSubscription::NewThreads);
        drafts.push(admission::queued_draft(
            &NewRun {
                bot: *bot,
                run,
                chat: arguments.chat,
                message,
                command: command_id,
                acting: account.id,
                settles_command: false,
                session_time_zone: session_time_zone.clone(),
            },
            allow_silent,
        ));
        if let Some(cwd) = &cwd {
            drafts.push(admission::context_draft(
                *bot,
                run,
                cwd,
                arguments.cwd_writable == Some(true),
                account.id,
            ));
        }
    }
    for run in steered_runs.values() {
        drafts.push(EventDraft::new(
            EventKind::RunSteered,
            Author::User(account.id),
            json!({"run": run, "message": message}),
        ));
    }
    let first_run = run_ids
        .first()
        .copied()
        .or_else(|| question_answers.first().map(|(_, run, _)| run.id));
    let mut message_draft =
        MessageDraft::user_send(account.id, arguments.chat, message, arguments.text)
            .run(if is_group { None } else { first_run })
            .runs(run_ids)
            .mentions(route.mentions)
            .all_bots(route.all_bots);
    if let Some(file) = arguments.file {
        message_draft = message_draft.file(file);
    }
    if let Some(reply) = arguments.reply_to {
        message_draft = message_draft.reply_to(reply);
    }
    drafts.insert(message_at, message_draft.into_draft());
    drafts.extend(
        question_expiries
            .iter()
            .copied()
            .map(crate::expiry::expiry_draft),
    );
    for (question, run, text) in &question_answers {
        drafts.push(
            EventDraft::new(
                EventKind::QuestionDecided,
                Author::User(account.id),
                json!({
                    "question": question.question,
                    "run": run.id,
                    "user": account.id,
                    "message": message,
                    "decision": {"kind": "answered", "text": text},
                }),
            )
            .acting(account.id),
        );
    }
    let mut targets = Vec::new();
    for bot in &routing_bots {
        if let Some(run) = steered_runs.get(bot) {
            targets.push(DispatchTarget::Steered {
                bot: *bot,
                run: *run,
            });
        } else if let Some((run, position)) = queued.get(bot) {
            targets.push(DispatchTarget::Queued {
                bot: *bot,
                run: *run,
                position: *position,
                cwd: cwd.clone(),
            });
        }
    }
    targets.extend(
        question_answers
            .iter()
            .map(|(question, run, _)| DispatchTarget::Answered {
                bot: run.bot,
                run: run.id,
                question: question.question,
            }),
    );
    targets.extend(question_expiries.iter().map(|due| DispatchTarget::Expired {
        bot: due.bot(),
        run: due.run(),
        question: due.id(),
    }));
    if !is_group && targets.is_empty() {
        return Err(ApiError::internal("a Chat send has no target"));
    }
    let result = serde_json::to_value(MessageSendResult {
        message,
        sender: account.id,
        targets,
    })
    .map_err(json_error)?;
    let appended = append_confirming(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        Vec::new(),
    )
    .await?;
    if appended.existing {
        plan.release();
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: {
            let mut bots = queue_bots;
            bots.extend(question_answers.iter().map(|(_, run, _)| run.bot));
            bots.extend(question_expiries.iter().map(|due| due.bot()));
            bots.sort_unstable();
            bots.dedup();
            bots
        },
        events: appended.events,
    })
}

fn pending_question_candidates(
    state: &State,
    chat: Id,
    account: Id,
    thread: Option<Id>,
) -> Vec<(QuestionView, RunView)> {
    let group = state.groups.contains_key(&chat);
    if group && thread.is_none() {
        return Vec::new();
    }
    let mut candidates: Vec<(QuestionView, RunView)> = state
        .questions_in(chat)
        .into_iter()
        .filter(|question| {
            let eligible = if state.groups.contains_key(&chat) {
                state
                    .group_role(chat, account)
                    .is_some_and(|role| role.includes(GroupRole::Post))
            } else {
                question.acting == account && state.can_use_bot(question.bot, account).is_some()
            };
            eligible && question.pending()
        })
        .filter_map(|question| {
            let run = state.runs.get(&question.run)?;
            if group
                && !state
                    .messages
                    .iter()
                    .find(|message| message.id == run.message)
                    .is_some_and(|message| message.thread_id == thread)
            {
                return None;
            }
            (run.status == RunStatus::Waiting && run.question == Some(question.question))
                .then(|| (question.clone(), run.clone()))
        })
        .collect();
    candidates.sort_by_key(|(question, _)| question.seq);
    candidates
}

/// The services a Bot's handoff writes through.
pub(crate) struct HandoffDeps<'a> {
    pub(crate) store: &'a Store,
    pub(crate) state: &'a Mutex<State>,
    pub(crate) groups: &'a GroupLocks,
    pub(crate) runs: &'a RunQueue,
}

/// What one Bot hands another: from which Run, to which Bot, and what it says.
pub(crate) struct HandoffRequest<'a> {
    pub(crate) token: &'a crate::state::BotToken,
    pub(crate) chat: Id,
    pub(crate) to: Id,
    pub(crate) text: String,
    pub(crate) file: Option<Id>,
}

/// Sends an ordinary Bot Message that hands work to another Bot in the same Group.
pub(crate) async fn bot_handoff_message(
    deps: HandoffDeps<'_>,
    request: HandoffRequest<'_>,
    command: Id,
    max_thread_handoffs: u32,
) -> Result<Outcome, ApiError> {
    let HandoffDeps {
        store,
        state,
        groups,
        runs,
    } = deps;
    let HandoffRequest {
        token,
        chat,
        to,
        text,
        file,
    } = request;
    if chat != token.chat {
        return Err(ApiError::forbidden(
            "a Bot's run token is bound to its own Conversation",
        ));
    }
    if to == token.bot {
        return Err(ApiError::invalid_argument(
            "a Bot cannot hand work to itself",
        ));
    }
    if text.trim().is_empty() && file.is_none() {
        return Err(ApiError::invalid_argument("a handoff needs text or a File"));
    }
    let fingerprint = format!(
        "bot.handoff:{}:{chat}:{to}:{}:{}",
        token.run,
        file.map_or_else(String::new, |file| file.to_string()),
        text
    );
    if let Some(record) = existing(store, command, &fingerprint).await? {
        let mut outcome = existing_outcome(store, command, record).await?;
        outcome.queued = vec![to];
        return Ok(outcome);
    }
    {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        ensure_bot_token_live(&state, token)?;
    }
    let mut plan = LockPlan::new();
    plan.lock_group(groups, chat).await;
    plan.admit(runs, to).await;
    let bots = std::collections::BTreeSet::from([token.bot, to]);
    for bot in &bots {
        plan.gate(runs, *bot).await;
    }
    {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        ensure_bot_token_live(&state, token)?;
    }
    if let Some(record) = existing(store, command, &fingerprint).await? {
        plan.release();
        let mut outcome = existing_outcome(store, command, record).await?;
        outcome.queued = vec![to];
        return Ok(outcome);
    }
    let (message, target_run, handoff, position) = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        let run = state
            .runs
            .get(&token.run)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Run"))?;
        if run.chat != chat || run.bot != token.bot || run.acting != token.acting {
            return Err(ApiError::forbidden(
                "the run token no longer names this Run",
            ));
        }
        let group = state
            .reads_group(chat, token.acting)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if !state
            .group_role(chat, token.acting)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden(
                "the acting User cannot post in the Group",
            ));
        }
        let has_bot = |bot: Id| {
            group
                .members
                .iter()
                .any(|member| member.member == GroupMemberRef::Bot { id: bot })
        };
        if !has_bot(token.bot) || !has_bot(to) {
            return Err(ApiError::not_found("no such Group Bot"));
        }
        if file.is_some_and(|file| state.file_of(chat, file).is_none()) {
            return Err(ApiError::invalid_argument(
                "a handoff File must belong to the same Group",
            ));
        }
        let source = state
            .messages
            .iter()
            .find(|message| message.id == run.message)
            .cloned()
            .ok_or_else(|| ApiError::internal("the source Message is gone"))?;
        let (root, mut path, hop) = source.handoff.map_or_else(
            || (source.id, vec![token.bot], 0),
            |handoff| (handoff.root, handoff.path, handoff.hop),
        );
        let thread = source.thread_id;
        let last_human = state
            .messages
            .iter()
            .filter(|message| message.chat == chat && message.thread_id == thread)
            .filter(|message| matches!(message.author, Author::User(_)))
            .map(|message| message.seq)
            .max();
        let automatic = state
            .messages
            .iter()
            .filter(|message| message.chat == chat && message.thread_id == thread)
            .filter(|message| message.seq > last_human.unwrap_or(neha::seq::Seq::ZERO))
            .filter(|message| message.handoff.is_some())
            .count();
        if automatic >= usize::try_from(max_thread_handoffs).unwrap_or(usize::MAX) {
            return Err(ApiError::invalid_argument(
                "a Thread has too many automatic handoffs until a User writes",
            ));
        }
        let hop = hop
            .checked_add(1)
            .filter(|hop| *hop <= neha::record::MAX_HANDOFF_HOPS)
            .ok_or_else(|| {
                ApiError::invalid_argument("a request has at most thirty-two handoffs")
            })?;
        path.push(to);
        let position = u32::try_from(state.active_runs(to).len())
            .ok()
            .and_then(|active| active.checked_add(1))
            .ok_or_else(|| ApiError::internal("too many Runs are active"))?;
        let message = Id::new();
        let target_run = Id::new();
        let handoff = neha::record::Handoff {
            root,
            hop,
            path,
            command,
        };
        (message, target_run, handoff, position)
    };
    let mut message_draft = MessageDraft::handoff(
        token.bot,
        token.acting,
        chat,
        message,
        text,
        token.run,
        handoff.clone(),
    )
    .target(target_run, to);
    if let Some(file) = file {
        message_draft = message_draft.file(file);
    }
    let allow_silent = false;
    let drafts = vec![
        message_draft.into_draft(),
        admission::queued_draft(
            &NewRun {
                bot: to,
                run: target_run,
                chat,
                message,
                command,
                acting: token.acting,
                settles_command: false,
                session_time_zone: None,
            },
            allow_silent,
        ),
    ];
    let result = json!({
        "message": message,
        "run": target_run,
        "bot": to,
        "handoff": handoff,
        "position": position,
        "silent": true,
    });
    let appended = append(
        store,
        state,
        command,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        plan.release();
        let mut outcome = recorded_outcome(store, command).await?;
        outcome.queued = vec![to];
        return Ok(outcome);
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![to],
        events: appended.events,
    })
}
