//! The Approval, Takeover, and Rule commands.
//!
//! An answer to an Approval or a takeover request, and the lasting rules a
//! User writes or removes. The Run execution's approval-card helpers stay in
//! the parent module because a run builds the same cards without a command.

use std::sync::Mutex;

use neha::id::Id;
use neha::record::{ApprovalReason, Author, EventDraft, EventKind, RuleEffect};
use serde_json::{Value, json};

use crate::computer_link::AccessCapabilities;
use crate::identity::Account;
use crate::server::{ApiError, control_change_draft, notify_control_change};
use crate::state::{ApprovalView, RuleView, RunStatus, State};

use super::{
    CommandContext, Outcome, append, can_use_bot_or_not_found, grants_with, json_error,
    known_usage, lasting_rule_path_at, offered_tools, path_covers, persistable_grant,
    recorded_outcome, replay_owned, store_error,
};
#[cfg(any(test, feature = "test-support"))]
use super::{pause_release_before_resume, pause_withdraw_before_answer};

/// Returns the rules a lasting answer to a first screen use records.
///
/// The answer covers the whole screen family, and a rule another answer
/// already wrote for the same `(Bot, acting User, tool)` is reused rather than
/// duplicated: two first-use cards both answered Always allow must leave one
/// consent per tool, or removing one answer's rules would leave the other
/// answer's duplicate covering the family. The second half of each entry is
/// the tool only for a rule the answer creates.
fn screen_answer_rules(state: &State, bot: Id, acting: Id) -> Vec<(Id, Option<&'static str>)> {
    neha_loop::tools::SCREEN_NAMES
        .iter()
        .map(|tool| {
            let active = state.rules.iter().find(|rule| {
                rule.bot == bot
                    && rule.user == acting
                    && rule.effect == RuleEffect::Allow
                    && rule.screen
                    && rule.tool == *tool
            });
            match active {
                Some(rule) => (rule.rule, None),
                None => (Id::new(), Some(*tool)),
            }
        })
        .collect()
}

/// Answers an approval the acting User is shown.
pub(super) async fn approval_decide(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    approval: Id,
    allow: bool,
    lasting: bool,
) -> Result<Outcome, ApiError> {
    // One answer per approval even when two clients answer at once.
    let _decisions = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.approval(approval).cloned()
    }
    .ok_or_else(|| ApiError::not_found("no such Approval"))?;
    if view.acting != account.id {
        return Err(ApiError::forbidden(
            "only the User the Bot acts for answers an approval",
        ));
    }
    let group = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.can_act_in_conversation(view.chat, view.bot, account.id) {
            return Err(ApiError::not_found("no such Approval"));
        }
        state.groups.contains_key(&view.chat)
    };
    if group && lasting {
        return Err(ApiError::invalid_argument(
            "a Group Approval cannot make a lasting rule",
        ));
    }
    let _group = if group {
        Some(context.groups.lock_many(&[view.chat]).await)
    } else {
        None
    };
    // Taking the Bot's access away takes the right to answer what it waits
    // for, even a card the record still lists in that Chat.
    can_use_bot_or_not_found(context, view.bot, account.id)?;
    if view.reason == ApprovalReason::Grant && lasting {
        // A lasting answer writes a folder grant for every later run on the
        // owner's Computer, so only the owner widens its machine access. The
        // acting User still allows this one action.
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let owner = state
            .bots
            .get(&view.bot)
            .map(|bot| bot.owner)
            .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
        if owner != account.id {
            return Err(ApiError::forbidden(
                "only the Bot's owner grants file access",
            ));
        }
    }
    if view.decided.is_some() || view.expired {
        return Err(ApiError::invalid_argument(
            "the approval is already decided",
        ));
    }
    if lasting && view.reason == ApprovalReason::FirstUseLocal {
        return Err(ApiError::invalid_argument(
            "a lasting rule cannot cover the first use of a Local Computer",
        ));
    }
    if lasting && !allow {
        return Err(ApiError::invalid_argument(
            "a lasting answer can only be an allow",
        ));
    }

    // The read of the Bot's grants and the events this answer writes must not
    // interleave with a run start's read and start event: hold the Bot's admit
    // lock in the same order a Bot update takes it.
    let _admit = context.runs.admit(view.bot).await;
    // The answer is recorded under the Bot's gate, so a stop that ended the
    // run first is seen here: a stopped run never resumes from an answer that
    // landed after it.
    let _gate = context.runs.gate(view.bot).await;
    let due = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.can_act_in_conversation(view.chat, view.bot, account.id) {
            return Err(ApiError::not_found("no such Approval"));
        }
        let waits = state
            .runs
            .get(&view.run)
            .is_some_and(|run| run.status == RunStatus::Waiting && run.approval == Some(approval));
        if !waits {
            return Err(ApiError::invalid_argument(
                "the run no longer waits for this approval",
            ));
        }
        if state
            .approval(approval)
            .is_some_and(|view| view.decided.is_some() || view.expired)
        {
            return Err(ApiError::invalid_argument(
                "the approval is already decided",
            ));
        }
        crate::expiry::due_request(
            &state,
            &context.expiry,
            crate::expiry::ExpiryKind::Approval,
            approval,
        )
    };
    if let Some(due) = due {
        let result = json!({
            "approval": approval,
            "run": view.run,
            "user": account.id,
            "status": "expired",
        });
        let appended = append(
            context.store,
            context.state,
            command_id,
            fingerprint,
            vec![crate::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![view.bot],
            events: appended.events,
        });
    }

    // A lasting answer records the derived rule in the same transaction, and
    // the decision names it.
    let lasting_grant = if lasting && view.reason == ApprovalReason::Grant {
        view.grant_folder.clone()
    } else {
        None
    };
    if lasting && view.reason == ApprovalReason::Grant && view.lasting_scope.is_none() {
        return Err(ApiError::invalid_argument(
            "this grant cannot become lasting",
        ));
    }
    if lasting && view.reason == ApprovalReason::Grant && lasting_grant.is_none() {
        return Err(ApiError::invalid_argument(
            "the action has no folder that can become a lasting grant",
        ));
    }
    if let Some(folder) = &lasting_grant
        && !persistable_grant(folder)
    {
        // A card written before the folder rule was checked can name a folder
        // no grant may carry; only the one action is allowed then.
        return Err(ApiError::invalid_argument(
            "this grant cannot become lasting",
        ));
    }
    if lasting_grant.is_some() {
        // A lasting answer writes a permanent grant, so it needs what a Bot
        // update grant needs: the Bot's final Computer must serve granted
        // folders. Before the machine greets this Space process, unknown is
        // treated as unsupported. A refused answer writes no decision, so the
        // approval stays pending and the owner can narrow access and answer
        // again.
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .bots
            .get(&view.bot)
            .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
        let computer = state
            .computers
            .get(&bot.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        if computer.kind != "local" {
            return Err(ApiError::invalid_argument(
                "a Hosted Computer serves no granted folders, so the approval cannot become a lasting grant",
            ));
        }
        let access = context
            .links
            .access_capabilities(computer.id)
            .unwrap_or(AccessCapabilities::UNSUPPORTED);
        if !access.grants {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support granted folders, so the approval cannot become a lasting grant",
            ));
        }
    }
    // A lasting answer to the first screen use covers the whole screen
    // family, so it writes one Allow rule per screen tool it does not already
    // cover. Every other lasting answer writes one rule, and the decision
    // names it.
    let screen_rules: Option<Vec<(Id, Option<&'static str>)>> =
        if lasting && view.reason == ApprovalReason::FirstScreenUse {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            Some(screen_answer_rules(&state, view.bot, view.acting))
        } else {
            None
        };
    let lasting_rule = if lasting && view.reason != ApprovalReason::Grant && screen_rules.is_none()
    {
        Some(Id::new())
    } else {
        None
    };
    let mut drafts = vec![
        EventDraft::new(
            EventKind::ApprovalDecided,
            Author::User(account.id),
            json!({
                "approval": approval,
                "run": view.run,
                "allow": allow,
                "lasting": lasting,
                "user": account.id,
                "rule": lasting_rule,
            }),
        )
        .acting(account.id),
    ];
    let mut result = json!({
        "approval": approval,
        "run": view.run,
        "user": account.id,
        "status": if allow { "allowed" } else { "denied" },
    });
    if let Some(rules) = &screen_rules {
        result["rules"] = json!(rules.iter().map(|(rule, _)| *rule).collect::<Vec<_>>());
        for (rule, new_tool) in rules {
            // A tool an earlier answer's rule already covers stays covered by
            // that rule: the answer names it in `result.rules` and writes
            // nothing, so no duplicate can outlive the rule it duplicates.
            let Some(tool) = new_tool else {
                continue;
            };
            drafts.push(
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(view.acting),
                    json!({
                        "rule": rule,
                        "bot": view.bot,
                        "user": view.acting,
                        "effect": RuleEffect::Allow,
                        "tool": tool,
                        "command_prefix": Value::Null,
                        "path_prefix": Value::Null,
                        "server": Value::Null,
                        "skill": Value::Null,
                        "script": Value::Null,
                        // Only a rule this consent wrote covers a screen
                        // action; a rule that merely shares a tool name is
                        // no consent.
                        "screen": true,
                    }),
                )
                .acting(view.acting),
            );
        }
    } else if let Some(rule) = lasting_rule {
        let cwd = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.runs.get(&view.run).and_then(|run| run.cwd.clone())
        };
        let derived = derived_rule(&view, cwd.as_deref())?;
        result["rule"] = json!(rule);
        // The ask rule the User just answered is obsolete only when the
        // derived allow rule covers everything the ask rule covered; a
        // narrower allow rule lets the wider ask stay for the rest.
        // Only the Ask rule that actually asked can be removed by the answer:
        // a rule that merely guarded an ambiguous command (or an Allow rule)
        // stays. A script's Allow covers only the Ask for that same skill and
        // script.
        let overridden = if view.reason == ApprovalReason::Rule && !view.ambiguous {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            view.rule
                .and_then(|rule| state.rules.iter().find(|view| view.rule == rule))
                .filter(|ask| ask.effect == RuleEffect::Ask)
                .filter(|ask| rule_covers(&derived, ask))
                .map(|ask| ask.rule)
        } else {
            None
        };
        drafts.push(
            EventDraft::new(
                EventKind::RuleAdded,
                Author::User(view.acting),
                json!({
                    "rule": rule,
                    "bot": view.bot,
                    "user": view.acting,
                    "effect": RuleEffect::Allow,
                    "tool": derived.tool,
                    "command_prefix": derived.command_prefix,
                    "path_prefix": derived.path_prefix,
                    "server": derived.server,
                    "skill": derived.skill,
                    "script": derived.script,
                }),
            )
            .acting(view.acting),
        );
        if let Some(overridden) = overridden {
            result["overridden"] = json!(overridden);
            drafts.push(
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(view.acting),
                    json!({"rule": overridden, "bot": view.bot, "user": view.acting}),
                )
                .acting(view.acting),
            );
        }
    }
    if let Some(folder) = &lasting_grant {
        let grants = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            let bot = state
                .bots
                .get(&view.bot)
                .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
            grants_with(&bot.grants, folder)?
        };
        result["grant"] = json!(folder);
        drafts.push(EventDraft::new(
            EventKind::BotUpdated,
            Author::User(view.acting),
            json!({"bot": view.bot, "grants": grants}),
        ));
    }
    let mut confirmation = None;
    if !allow {
        // A denied action ends its run now, in the same transaction as the
        // decision: another run may hold the Bot, and a subscriber must see
        // the decision, the Bot's explanation, and the final state in order.
        let run = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.runs.get(&view.run).cloned()
        }
        .ok_or_else(|| ApiError::internal("the denied run vanished"))?;
        let reply = Id::new();
        let usage = known_usage(context.state, run.id);
        let text = "You denied the action, so I stopped.";
        let error = text;
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(view.bot),
                json!({"message": reply, "chat": run.chat, "text": text, "run": run.id}),
            )
            .acting(view.acting),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(view.bot),
                json!({
                    "run": run.id,
                    "status": RunStatus::Failed,
                    "reply": reply,
                    "usage": usage,
                    "error": error,
                }),
            )
            .acting(view.acting),
        );
        result["message"] = json!(run.message);
        result["reply"] = json!(reply);
        result["usage"] = json!(usage);
        result["error"] = json!(error);
        if run.settles_command {
            confirmation = Some((
                run.command,
                json!({
                    "run": run.id,
                    "message": run.message,
                    "status": RunStatus::Failed,
                    "reply": reply,
                    "text": text,
                    "usage": usage,
                    "error": error,
                }),
            ));
        }
    }
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        confirmation,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![view.bot],
        events: appended.events,
    })
}

/// Answers one run's takeover request.
///
/// Take control records the User's acceptance and changes nothing else: the
/// request stays answerable and visible until a claim for that User takes the
/// screen, which turns it into a wait for control. Not now records the
/// answer and resumes the run with the sentence that says the User could not
/// take over; after an acceptance the same answer withdraws it.
pub(super) async fn takeover_decide(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    run: Id,
    request: Id,
    take_control: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // The answer is a wait transition of one run on one screen: the screen's
    // guard is held from the read through the append, so a claim, a release,
    // and another answer to the same request are ordered with it and can never
    // record incompatible answers.
    let first = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&run)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such run"))?
    };
    if first.acting != account.id {
        return Err(ApiError::forbidden(
            "only the User the Bot acts for answers a takeover request",
        ));
    }
    // Taking the Bot's access away takes the right to answer for its Run.
    can_use_bot_or_not_found(context, first.bot, account.id)?;
    let computer = first
        .computer
        .ok_or_else(|| ApiError::internal("the run has no Computer"))?;
    let ordering = context.screens.lock_control(computer, first.bot).await;
    // One answer per request, even when two clients answer at once.
    let _decisions = context.approvals.lock().await;
    let view = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&run)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such run"))?
    };
    // The answer names the request it answers. A delayed answer to an earlier
    // request of the same run reads the run's current state and changes
    // nothing, so a retry from a slow client cannot answer a later Card.
    let Some(waiting) = view.waiting.clone().filter(|wait| {
        wait.reason == neha::record::RunWaitReason::Takeover && wait.request == Some(request)
    }) else {
        drop(ordering);
        return current_takeover(
            context,
            command_id,
            fingerprint,
            account,
            &view,
            "stale_request",
        )
        .await;
    };
    if waiting.answer == Some(neha::record::TakeoverAnswer::NotNow) {
        drop(ordering);
        return current_takeover(
            context,
            command_id,
            fingerprint,
            account,
            &view,
            "already_resolved",
        )
        .await;
    }
    let mut drafts = Vec::new();
    let mut result = json!({
        "run": run,
        "user": account.id,
        "request": request,
    });
    if take_control {
        result["status"] = json!("taking_control");
        // A second Take control for the same request is the same acceptance:
        // it records nothing new and answers with the state it found.
        if waiting.answer.is_some() {
            drop(ordering);
            return current_takeover(
                context,
                command_id,
                fingerprint,
                account,
                &view,
                "taking_control",
            )
            .await;
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::Takeover,
                    "text": waiting.text,
                    "answer": neha::record::TakeoverAnswer::TakeControl,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        let mut result_waiting = json!({
            "reason": "takeover",
            "text": waiting.text,
            "answer": "take_control",
            "request": request,
        });
        // A User who already holds this screen (including inside the
        // reconnect grace) takes the screen by accepting: the accepted
        // request becomes the wait for control now, in the same append, so a
        // release that follows resumes the run instead of leaving the Card
        // waiting for a claim the panel will not send.
        if context.screens.holds(computer, view.bot, account.id) {
            drafts.push(
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::User(account.id),
                    json!({
                        "run": run,
                        "reason": neha::record::RunWaitReason::Control,
                        "answer": neha::record::TakeoverAnswer::TakeControl,
                        "request": request,
                    }),
                )
                .acting(account.id),
            );
            result_waiting = json!({
                "reason": "control",
                "answer": "take_control",
                "request": request,
            });
        }
        result["waiting"] = result_waiting;
        result["run_status"] = serde_json::to_value(view.status).map_err(json_error)?;
    } else {
        // Not now is the User's words in the Chat; the run reads the sentence
        // the prompt carries and continues without them. An accepted request
        // is withdrawn the same way: the User is done without the screen.
        let message = Id::new();
        let text = "Not now. Continue without me, and try another way if you can.";
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({"message": message, "chat": view.chat, "text": text, "run": run}),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::Takeover,
                    "text": waiting.text,
                    "answer": neha::record::TakeoverAnswer::NotNow,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        drafts.push(crate::screens::run_resumed_draft(
            &view,
            neha::record::RunResumeReason::TakeoverDeclined,
            crate::state::TAKEOVER_DECLINED_NOTE,
        ));
        result["status"] = json!("declined");
        result["message"] = json!(message);
        result["text"] = json!(text);
        result["run_status"] = json!(crate::state::RunStatus::Running);
        result["waiting"] = Value::Null;
    }
    let queued = if take_control {
        Vec::new()
    } else {
        vec![view.bot]
    };
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    drop(ordering);
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued,
        events: appended.events,
    })
}

/// Answers a takeover request the record did not take.
///
/// The answer changed nothing: the request was already answered, a later one
/// replaced it, or a release resolved it. The Space records the answer and
/// replies with the run's current state, so a client that retried after a
/// race reads where the run went rather than a failure it cannot act on. A
/// client must follow the state it reads and never apply the answer it sent.
async fn current_takeover(
    context: &CommandContext<'_>,
    command_id: Id,
    fingerprint: String,
    account: &Account,
    view: &crate::state::RunView,
    status: &str,
) -> Result<Outcome, ApiError> {
    let mut result = json!({
        "run": view.id,
        "user": account.id,
        "status": status,
        "run_status": view.status,
    });
    result["waiting"] = serde_json::to_value(&view.waiting).map_err(json_error)?;
    // An idempotent answer still owes a retry the same reply.
    context
        .store
        .record_command_result(command_id, &fingerprint, result.clone())
        .await
        .map_err(store_error)?;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The drafts that turn the takeover requests one User accepted on a screen
/// into waits for that screen, when their claim took it.
pub(crate) fn claim_takeover_drafts(
    state: &Mutex<State>,
    computer: Id,
    bot: Id,
    user: Id,
) -> Vec<EventDraft> {
    let Ok(state) = state.lock() else {
        return Vec::new();
    };
    state
        .accepted_takeovers(computer, bot, user)
        .iter()
        .map(|run| {
            let request = run.waiting.as_ref().and_then(|wait| wait.request);
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(user),
                json!({
                    "run": run.id,
                    "reason": neha::record::RunWaitReason::Control,
                    "answer": neha::record::TakeoverAnswer::TakeControl,
                    "request": request,
                }),
            )
            .acting(user)
        })
        .collect()
}

/// Gives back the screen of one Bot the caller controls.
///
/// A terminal client has no screen connection: it names the Bot whose screen
/// it holds, and the Space releases the control its account has, inside the
/// reconnect grace as well. The Computer is told the control ended, the change
/// and the resume of the runs it held are recorded together, and the Bot's
/// queue wakes.
///
/// A User who accepted a takeover and never claimed the screen holds no
/// control to release. Their release answers that request instead: the run
/// continues without them, which is the state the command reports.
pub(super) async fn control_release(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (computer, screened) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = view.computer;
        let computer_view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        // Only a Hosted Computer run by a worker has a screen.
        let screened = computer_view.kind == "hosted" && context.workers;
        (computer, screened)
    };
    if !screened {
        return Err(ApiError::invalid_argument(
            "the Bot's Computer has no screen",
        ));
    }
    // The release and the Computer notice happen under the screen's control
    // guard: the state the Space applies and the truth the Computer hears are
    // ordered with every claim and with a reconnect's restatement.
    let ordering = context.screens.lock_control(computer, bot).await;
    let Some(change) = context
        .screens
        .release_held_intent(computer, bot, account.id)
    else {
        // The screen's guard stays held: answering the accepted takeover is a
        // wait transition of the same screen, ordered with every claim and
        // with a claim's conversion of the same request.
        return release_unclaimed_takeover(
            context,
            account,
            command_id,
            fingerprint,
            bot,
            computer,
            ordering,
        )
        .await;
    };
    let resumed =
        crate::screens::control_resume_drafts(context.state, change.computer(), change.bot());
    // The release reads the waits its screen held, then records them: the
    // screen's guard stays held across both, so another resume path cannot
    // record a second resume for the same wait in between.
    #[cfg(any(test, feature = "test-support"))]
    pause_release_before_resume(change.computer()).await;
    let mut drafts = vec![control_change_draft(&change)];
    drafts.extend(resumed.iter().cloned());
    let result = json!({
        "user": account.id,
        "bot": bot,
        "computer": computer,
        "session": change.session(),
        "action": change.action(),
        "resumed": !resumed.is_empty(),
    });
    // The record takes the change and the resumes it settles before the live
    // lease moves or the Computer hears the release: a store failure leaves
    // the control held, so a retry records one release and wakes the run.
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        drop(ordering);
        return recorded_outcome(context.store, command_id).await;
    }
    let released = context.screens.release_held(computer, bot, account.id);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the release planned on"
    );
    notify_control_change(context.links, context.state, &change);
    drop(ordering);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: if resumed.is_empty() {
            Vec::new()
        } else {
            vec![bot]
        },
        events: appended.events,
    })
}

/// Answers the accepted takeover a release finds where no control is held.
///
/// The User accepted the Bot's request but the screen was never claimed, so
/// there is nothing to give back. Their I'm done still ends the request: the
/// run continues without them, and the command reports that instead of a
/// conflict. A request nobody answered, and a screen nobody controls, are
/// reported as the state they are.
async fn release_unclaimed_takeover(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    computer: Id,
    _ordering: tokio::sync::OwnedMutexGuard<()>,
) -> Result<Outcome, ApiError> {
    let (accepted, unanswered) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.accepted_takeover_of(computer, bot, account.id),
            state
                .runs
                .values()
                .find(|run| {
                    run.bot == bot
                        && run.acting == account.id
                        && run.computer == Some(computer)
                        && run.waiting.as_ref().is_some_and(|wait| {
                            wait.reason == neha::record::RunWaitReason::Takeover
                                && wait.answer.is_none()
                                && wait.request.is_some()
                        })
                })
                .cloned(),
        )
    };
    let Some(run) = accepted else {
        if unanswered.is_some() {
            return Err(ApiError::conflict(
                "the Bot is waiting for your answer to its takeover request",
            ));
        }
        return Err(ApiError::conflict("you are not controlling this screen"));
    };
    let request = run
        .waiting
        .as_ref()
        .and_then(|wait| wait.request)
        .ok_or_else(|| ApiError::internal("an accepted takeover names its request"))?;
    // The screen's guard stays held by the caller, so a claim that wants to
    // convert this same accepted request is ordered after this withdrawal.
    #[cfg(any(test, feature = "test-support"))]
    pause_withdraw_before_answer(computer).await;
    let message = Id::new();
    let text = "Not now. Continue without me, and try another way if you can.";
    let result = json!({
        "user": account.id,
        "bot": bot,
        "computer": computer,
        "session": Value::Null,
        "action": "withdrawn",
        "run": run.id,
        "request": request,
        "message": message,
        "text": text,
    });
    let drafts = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({"message": message, "chat": run.chat, "text": text, "run": run.id}),
        ),
        EventDraft::new(
            EventKind::RunWaiting,
            Author::User(account.id),
            json!({
                "run": run.id,
                "reason": neha::record::RunWaitReason::Takeover,
                "text": run.waiting.as_ref().and_then(|wait| wait.text.clone()),
                "answer": neha::record::TakeoverAnswer::NotNow,
                "request": request,
            }),
        )
        .acting(account.id),
        crate::screens::run_resumed_draft(
            &run,
            neha::record::RunResumeReason::TakeoverDeclined,
            crate::state::TAKEOVER_DECLINED_NOTE,
        ),
    ];
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![bot],
        events: appended.events,
    })
}

/// Adds a lasting rule about a Bot the caller owns.
#[allow(clippy::too_many_arguments)]
pub(super) async fn rule_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    effect: RuleEffect,
    tool: String,
    command_prefix: Option<String>,
    path_prefix: Option<String>,
    skill: Option<String>,
    script: Option<String>,
    server: Option<String>,
) -> Result<Outcome, ApiError> {
    // A command that already ran replays its recorded answer before any
    // discovery: the rule it recorded needs no server today.
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let tool = tool.trim().to_owned();
    if tool.is_empty() {
        return Err(ApiError::invalid_argument("a rule needs a tool"));
    }
    // A lasting rule covers a Computer action; a record tool is an operation
    // the rules never see. A Vault tool is one too: its call never asks the
    // approvals, so a rule about it could never match. A server's tool may
    // share a built-in name, and a server rule names its server, so only a
    // rule with no server can mistake one for a Computer action.
    if server.is_none()
        && skill.is_none()
        && script.is_none()
        && (neha_loop::tools::is_memory(&tool)
            || neha_loop::tools::is_plan(&tool)
            || neha_loop::tools::is_vault(&tool))
    {
        return Err(ApiError::invalid_argument(
            "a lasting rule names a Computer action, not a record tool",
        ));
    }
    // A screen tool asks for the User's consent by itself on its first use, and
    // that answer writes the rules that cover the screen family. A rule command
    // cannot stand in for that consent, so it names no screen tool.
    if server.is_none() && skill.is_none() && script.is_none() && neha_loop::tools::is_screen(&tool)
    {
        return Err(ApiError::invalid_argument(
            "a screen rule comes from the answer to the first screen use, not from a rule command",
        ));
    }
    let command_prefix = match command_prefix {
        Some(prefix) => {
            let prefix = prefix.trim();
            if prefix.is_empty() {
                return Err(ApiError::invalid_argument(
                    "a command prefix needs a command",
                ));
            }
            Some(prefix.to_owned())
        }
        None => None,
    };
    let path_prefix = match path_prefix {
        Some(prefix) => {
            let prefix = prefix.trim();
            if prefix.is_empty() {
                return Err(ApiError::invalid_argument("a path prefix needs a path"));
            }
            Some(neha::folder::lexical(prefix))
        }
        None => None,
    };
    if command_prefix.is_some() && path_prefix.is_some() {
        return Err(ApiError::invalid_argument(
            "a rule names a command prefix or a path prefix, not both",
        ));
    }
    if command_prefix.is_some() && tool != neha_loop::tools::SHELL {
        return Err(ApiError::invalid_argument(
            "only a shell rule takes a command prefix",
        ));
    }
    if path_prefix.is_some()
        && !matches!(
            tool.as_str(),
            neha_loop::tools::READ_FILE
                | neha_loop::tools::WRITE_FILE
                | neha_loop::tools::LIST_FILES
        )
    {
        return Err(ApiError::invalid_argument(
            "only a file rule takes a path prefix",
        ));
    }
    let script_rule = skill.is_some() || script.is_some();
    let script_tool = tool == neha_loop::tools::RUN_SKILL_SCRIPT;
    if server.is_some() {
        // A server's tool may be named anything, a built-in spelling
        // included; the server's id tells it from the built-in.
        if script_rule {
            return Err(ApiError::invalid_argument(
                "a server rule names a server's tool, not a skill's script",
            ));
        }
        if command_prefix.is_some() || path_prefix.is_some() {
            return Err(ApiError::invalid_argument(
                "a server rule takes no command or path prefix",
            ));
        }
    } else if script_rule != script_tool {
        return Err(ApiError::invalid_argument(
            "a run_skill_script rule names its skill and its script, and no other tool does",
        ));
    }

    // A rule that names no server and no script matches a tool name, whether
    // the Bot loop runs it or every MCP server of that name's tool. A name
    // the loop does not run may still be one a server offers, so it is
    // discovered rather than refused: only a name one of the servers this
    // Bot may call actually lists is accepted, and an unreachable server
    // lists nothing. Discovery is bounded per server and runs before this
    // command takes the approvals lock, so no lock is held across the
    // network. A built-in name needs no discovery: the loop always offers it.
    if server.is_none() && !script_rule && !neha_loop::tools::is_builtin(&tool) {
        let (owned, servers) = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            (
                state.owned_bot(bot, account.id).is_some(),
                state.mcps_of(bot, account.id).len(),
            )
        };
        // Another User's Bot is answered as missing below; a rule that cannot
        // be recorded is worth no discovery.
        if owned {
            let offered = if servers == 0 {
                None
            } else {
                Some(
                    offered_tools(
                        context.state,
                        context.home,
                        context.secrets,
                        bot,
                        account.id,
                        false,
                        false,
                    )
                    .await,
                )
            };
            let known = offered.is_some_and(|offered| {
                offered
                    .mcp
                    .by_name
                    .values()
                    .any(|exposed| exposed.tool == tool)
            });
            if !known {
                return Err(ApiError::invalid_argument(format!(
                    "there is no tool named {tool}"
                )));
            }
        }
    }

    // A rule that names a server matches only that server's tool, so the
    // name is discovered against the server the Bot may call rather than
    // accepted from the command line alone. An unreachable server lists
    // nothing, so a rule about one of its tools is refused like an unknown
    // name; a built-in name still needs no discovery.
    //
    // The identifier the discovery validated is carried to the write below:
    // discovery runs before the approvals lock, so the name can reach a
    // different server before the rule is recorded.
    let mut validated_server: Option<Id> = None;
    if let Some(name) = &server
        && !script_rule
        && !neha_loop::tools::is_builtin(&tool)
    {
        let (owned, target, usable) = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            let target = state.mcp_named(name.trim()).map(|view| view.server);
            let usable = target.is_some_and(|server| {
                state
                    .mcps_of(bot, account.id)
                    .iter()
                    .any(|known| known.server == server)
            });
            (state.owned_bot(bot, account.id).is_some(), target, usable)
        };
        // A named rule that needs discovery is answered here: it cannot be
        // recorded from a name the Bot cannot call, and it cannot fall through
        // to the write below and skip the tool check. The write re-checks the
        // resolved id, so a server replaced or disabled after this read is
        // refused instead of taking the rule.
        if !owned {
            return Err(ApiError::not_found("no such Bot"));
        }
        let Some(target) = target else {
            return Err(ApiError::not_found("no such MCP server"));
        };
        if !usable {
            return Err(ApiError::invalid_argument(
                "the Bot cannot call this server, so a rule about it would never match",
            ));
        }
        let offered = offered_tools(
            context.state,
            context.home,
            context.secrets,
            bot,
            account.id,
            false,
            false,
        )
        .await;
        let known = offered
            .mcp
            .by_name
            .values()
            .any(|exposed| exposed.server == target && exposed.tool == tool);
        if !known {
            return Err(ApiError::invalid_argument(format!(
                "there is no tool named {tool} on that server"
            )));
        }
        validated_server = Some(target);
    }

    // Answers and rule changes serialize together: two clients cannot add one
    // rule twice. The network step above ran before this lock was taken, and a
    // delivery that finished while it ran replays its recorded answer here.
    let _decisions = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }

    let (existing_rule, owned, hosted, skill, script, server, skill_name, server_name) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        // A script rule names the installed skill by its identifier, so a
        // replacement under the same name never inherits the rule.
        let (skill, script, skill_name) = if script_rule {
            if command_prefix.is_some() || path_prefix.is_some() {
                return Err(ApiError::invalid_argument(
                    "a run_skill_script rule takes no command or path prefix",
                ));
            }
            let (Some(name), Some(script)) = (skill, script) else {
                return Err(ApiError::invalid_argument(
                    "a run_skill_script rule names its skill and its script",
                ));
            };
            // Only the Bot's owner may look at what its skills hold; and only
            // a skill the Bot may use can match its call, so the lookup is the
            // same one the run makes and two libraries cannot be confused.
            if state.owned_bot(bot, account.id).is_none() {
                return Err(ApiError::not_found("no such Bot"));
            }
            let mut named = state
                .skills_of(bot)
                .into_iter()
                .filter(|view| view.name == name);
            let Some(view) = named.next() else {
                return Err(ApiError::not_found("no such skill"));
            };
            if named.next().is_some() {
                return Err(ApiError::invalid_argument(
                    "more than one enabled skill is named this, so the rule names no one skill",
                ));
            }
            if !view
                .scripts
                .iter()
                .any(|candidate| candidate.name == script)
            {
                return Err(ApiError::invalid_argument(
                    "the skill carries no such script",
                ));
            }
            let name = view.name.clone();
            (Some(view.id), Some(script), Some(name))
        } else {
            (None, None, None)
        };
        // A server rule names the connected server by its identifier, and
        // only a server this Bot may call is worth a rule. When discovery ran
        // for this name, the identifier it validated is the one recorded, and
        // only while the name still reaches it and the Bot may still call it:
        // otherwise the rule would land on a server whose tool list never
        // named the tool.
        let (server, server_name) = match server {
            Some(name) => {
                if state.owned_bot(bot, account.id).is_none() {
                    return Err(ApiError::not_found("no such Bot"));
                }
                if let Some(validated) = validated_server {
                    let usable = state
                        .mcps_of(bot, account.id)
                        .iter()
                        .any(|server| server.server == validated);
                    match state.mcp_named(name.trim()) {
                        Some(view) if view.server == validated && usable => {
                            (Some(validated), Some(view.name.clone()))
                        }
                        _ => {
                            return Err(ApiError::invalid_argument(
                                "the MCP server changed while the rule was being checked",
                            ));
                        }
                    }
                } else {
                    // A named rule whose tool needs discovery must have been
                    // validated above; reaching this arm means the command's
                    // first lookup differed from the write, so the name is not
                    // trusted now.
                    if !script_rule && !neha_loop::tools::is_builtin(&tool) {
                        return Err(ApiError::invalid_argument(
                            "the MCP server changed while the rule was being checked",
                        ));
                    }
                    let Some(view) = state.mcp_named(name.trim()) else {
                        return Err(ApiError::not_found("no such MCP server"));
                    };
                    let usable = state
                        .mcps_of(bot, account.id)
                        .iter()
                        .any(|server| server.server == view.server);
                    if !usable {
                        return Err(ApiError::invalid_argument(
                            "the Bot cannot call this server, so a rule about it would never match",
                        ));
                    }
                    (Some(view.server), Some(view.name.clone()))
                }
            }
            None => (None, None),
        };
        let existing = state
            .rules
            .iter()
            .find(|rule| {
                rule.user == account.id
                    && rule.bot == bot
                    && rule.effect == effect
                    && rule.tool == tool
                    && rule.command_prefix == command_prefix
                    && rule.path_prefix == path_prefix
                    && rule.skill == skill
                    && rule.script == script
                    && rule.server == server
            })
            .cloned();
        let owned = state.owned_bot(bot, account.id).is_some();
        let hosted = state.bots.get(&bot).is_some_and(|view| {
            state
                .computers
                .get(&view.computer)
                .is_some_and(|computer| computer.kind == "hosted")
        });
        (
            existing,
            owned,
            hosted,
            skill,
            script,
            server,
            skill_name,
            server_name,
        )
    };
    if !owned {
        return Err(ApiError::not_found("no such Bot"));
    }
    // A Hosted Computer runs inside its sandbox with no approval step, so a
    // rule about a Computer action would never match there: refuse to record
    // one the User would believe was in force. A call the Space serves itself
    // — a skill's script or an MCP server's tool — has its own approvals on
    // every Computer kind, so a rule about it is recorded.
    if hosted
        && server.is_none()
        && neha_loop::tools::is_builtin(&tool)
        && tool != neha_loop::tools::RUN_SKILL_SCRIPT
    {
        return Err(ApiError::invalid_argument(
            "a rule about a Computer action applies only to a Bot on a Local Computer; \
             a Hosted Computer never asks. A skill's script and an MCP server's tool are \
             Space-served calls, so a rule about them is allowed on either Computer.",
        ));
    }
    if let Some(rule) = existing_rule {
        // The same rule made twice is the rule that already exists. Record the
        // answer, so deleting the rule later cannot turn a retry into a new
        // rule with a new identifier.
        let mut result = serde_json::to_value(rule).map_err(json_error)?;
        // The record keeps identities; a reader that shows the rule after
        // adding it gets the names the listing shows too.
        if let Some(name) = &skill_name {
            result["skill_name"] = json!(name);
        }
        if let Some(name) = &server_name {
            result["server_name"] = json!(name);
        }
        context
            .store
            .record_command_result(command_id, &fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }

    let rule = Id::new();
    let draft = EventDraft::new(
        EventKind::RuleAdded,
        Author::User(account.id),
        json!({
            "rule": rule,
            "bot": bot,
            "user": account.id,
            "effect": effect,
            "tool": tool,
            "command_prefix": command_prefix,
            "path_prefix": path_prefix,
            "skill": skill,
            "script": script,
            "server": server,
        }),
    )
    .acting(account.id);
    let result = json!({
        "rule": rule,
        "bot": bot,
        "user": account.id,
        "effect": effect,
        "tool": tool,
        "command_prefix": command_prefix,
        "path_prefix": path_prefix,
        "skill": skill,
        "skill_name": skill_name,
        "script": script,
        "server": server,
        "server_name": server_name,
    });
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    let Some(event) = appended.events.first() else {
        return Err(ApiError::internal("the rule was not recorded"));
    };

    Ok(Outcome {
        committed: Some(event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes a lasting rule its maker or the Bot's owner no longer wants.
pub(super) async fn rule_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    rule: Id,
) -> Result<Outcome, ApiError> {
    let _decisions = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        // The maker or the Bot's owner is part of the lookup: a rule another
        // account cannot remove looks exactly like a rule that does not
        // exist, so the answer never tells which rules the Space holds.
        state
            .rules
            .iter()
            .find(|view| {
                view.rule == rule
                    && (view.user == account.id || state.owned_bot(view.bot, account.id).is_some())
            })
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Rule"))?
    };
    let draft = EventDraft::new(
        EventKind::RuleRemoved,
        Author::User(account.id),
        json!({"rule": rule, "bot": view.bot, "user": account.id}),
    )
    .acting(account.id);
    let result = json!({"rule": rule, "user": account.id});
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) fn approval_cards_in(
    state: &State,
    group: Id,
    account: Id,
) -> Result<Vec<Value>, ApiError> {
    state
        .reads_group(group, account)
        .ok_or_else(|| ApiError::not_found("no such Group"))?;
    state
        .approvals_visible_in(group, account)
        .into_iter()
        .map(|audience| {
            if audience.waiting_on == account {
                state
                    .approval(audience.approval)
                    .map(|view| serde_json::to_value(view).map_err(json_error))
                    .unwrap_or_else(|| serde_json::to_value(audience).map_err(json_error))
            } else {
                serde_json::to_value(audience).map_err(json_error)
            }
        })
        .collect()
}

/// Returns whether a derived allow rule covers everything one ask rule covers.
///
/// The rule's tool must match, and its prefix must cover the ask's prefix of
/// the same kind. A tool-only ask rule is covered only by a tool-only allow
/// rule, and an allow rule with a prefix never covers it.
fn rule_covers(derived: &DerivedRule, ask: &RuleView) -> bool {
    if ask.tool != derived.tool {
        return false;
    }
    // A server's tool rule covers only the Ask rule for that same server and
    // tool. An Ask rule that names no server is wider, so it stays.
    if let Some(server) = derived.server {
        return ask.server == Some(server)
            && ask.command_prefix.is_none()
            && ask.path_prefix.is_none()
            && ask.skill.is_none()
            && ask.script.is_none();
    }
    if ask.server.is_some() {
        return false;
    }
    // A script rule covers only the Ask for that same skill and script.
    if derived.skill.is_some() || derived.script.is_some() {
        return ask.skill == derived.skill && ask.script == derived.script;
    }
    if ask.skill.is_some() || ask.script.is_some() {
        return false;
    }
    match (
        derived.command_prefix.as_deref(),
        derived.path_prefix.as_deref(),
    ) {
        (Some(prefix), _) => ask
            .command_prefix
            .as_deref()
            .is_some_and(|ask| ask.starts_with(prefix)),
        (None, Some(prefix)) => ask
            .path_prefix
            .as_deref()
            .is_some_and(|ask| path_covers(prefix, ask)),
        (None, None) => ask.command_prefix.is_none() && ask.path_prefix.is_none(),
    }
}

/// The lasting rule an "Always allow" makes from the action it answered.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DerivedRule {
    tool: String,
    command_prefix: Option<String>,
    path_prefix: Option<String>,
    server: Option<Id>,
    skill: Option<Id>,
    script: Option<String>,
}

/// Derives the lasting rule an "Always allow" makes from the action.
fn derived_rule(view: &ApprovalView, cwd: Option<&str>) -> Result<DerivedRule, ApiError> {
    let tool = view.tool.clone();
    // A card made for a server's tool names that server and the tool's
    // original name, so the rule that Always allow writes is exact.
    if let Some(server) = view.server {
        return Ok(DerivedRule {
            tool,
            command_prefix: None,
            path_prefix: None,
            server: Some(server),
            skill: None,
            script: None,
        });
    }
    let plain = |command_prefix, path_prefix| DerivedRule {
        tool: tool.clone(),
        command_prefix,
        path_prefix,
        server: None,
        skill: None,
        script: None,
    };
    match view.tool.as_str() {
        neha_loop::tools::RUN_SKILL_SCRIPT => {
            let (Some(skill), Some(script)) = (view.skill, view.script.as_deref()) else {
                return Err(ApiError::invalid_argument(
                    "the action names no skill and script to make a rule from",
                ));
            };
            Ok(DerivedRule {
                tool,
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: Some(skill),
                script: Some(script.to_owned()),
            })
        }
        neha_loop::tools::SHELL => {
            let command = view
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let word = command.split_whitespace().next().ok_or_else(|| {
                ApiError::invalid_argument("the action has no command to make a rule from")
            })?;

            Ok(plain(Some(word.to_owned()), None))
        }
        neha_loop::tools::READ_FILE
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::LIST_FILES => {
            if view
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .is_none()
            {
                return Err(ApiError::invalid_argument(
                    "the action has no path to make a rule from",
                ));
            }
            // The card and the rule share one computation, so the scope shown
            // is exactly the scope recorded.
            let scope = lasting_rule_path_at(&view.arguments, cwd).ok_or_else(|| {
                // A frightening path may be answered once, but it cannot
                // become a lasting scope: its parent is not meaningful.
                ApiError::invalid_argument("the action path cannot make a lasting rule")
            })?;

            Ok(plain(None, Some(scope)))
        }
        _ => Ok(plain(None, None)),
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::RuleEffect;
    use neha::seq::Seq;

    use crate::state::RuleView;

    use super::rule_covers;

    fn ask(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> RuleView {
        RuleView {
            rule: Id::new(),
            bot: Id::new(),
            user: Id::new(),
            effect: RuleEffect::Ask,
            tool: tool.to_owned(),
            command_prefix: command_prefix.map(ToOwned::to_owned),
            path_prefix: path_prefix.map(ToOwned::to_owned),
            server: None,
            skill: None,
            script: None,
            screen: false,
            seq: Seq::from_i64(1).unwrap(),
        }
    }

    fn derived(
        tool: &str,
        command_prefix: Option<&str>,
        path_prefix: Option<&str>,
    ) -> super::DerivedRule {
        super::DerivedRule {
            tool: tool.to_owned(),
            command_prefix: command_prefix.map(ToOwned::to_owned),
            path_prefix: path_prefix.map(ToOwned::to_owned),
            server: None,
            skill: None,
            script: None,
        }
    }

    fn script_rule(skill: Id, script: &str) -> super::DerivedRule {
        super::DerivedRule {
            tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: Some(skill),
            script: Some(script.to_owned()),
        }
    }

    fn ask_script(skill: Id, script: &str) -> RuleView {
        RuleView {
            rule: Id::new(),
            bot: Id::new(),
            user: Id::new(),
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: Some(skill),
            script: Some(script.to_owned()),
            screen: false,
            seq: Seq::from_i64(1).unwrap(),
        }
    }

    #[test]
    fn a_derived_rule_covers_the_asks_it_contains() {
        let covers = |tool: &str,
                      command_prefix: Option<&str>,
                      path_prefix: Option<&str>,
                      ask: &RuleView| {
            rule_covers(&derived(tool, command_prefix, path_prefix), ask)
        };

        // A command prefix covers its longer commands, not the other way.
        assert!(covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("git status"), None)
        ));
        assert!(covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("git"), None)
        ));
        assert!(!covers(
            "shell",
            Some("git status"),
            None,
            &ask("shell", Some("git"), None)
        ));
        // Command prefixes are raw `starts_with`, so `git` covers `github`.
        assert!(covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("github"), None)
        ));

        // A tool-only ask is covered only by a tool-only allow.
        assert!(!covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", None, None)
        ));
        assert!(covers("shell", None, None, &ask("shell", None, None)));

        // The tool must be the same.
        assert!(!covers(
            "write_file",
            None,
            Some("."),
            &ask("read_file", None, Some("notes.txt"))
        ));

        // A path covers the paths under it, on a segment boundary.
        assert!(covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("/a/b"))
        ));
        assert!(covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("/a"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/a/b"),
            &ask("write_file", None, Some("/a"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("/ab"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("a/b"))
        ));

        // The workspace root covers relative asks and no absolute one.
        assert!(covers(
            "write_file",
            None,
            Some("."),
            &ask("write_file", None, Some("notes.txt"))
        ));
        assert!(covers(
            "write_file",
            None,
            Some("."),
            &ask("write_file", None, Some("dir/file"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("."),
            &ask("write_file", None, Some("/abs"))
        ));
        assert!(covers(
            "write_file",
            None,
            Some("/"),
            &ask("write_file", None, Some("/abs"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/"),
            &ask("write_file", None, Some("rel"))
        ));

        // A script's allow covers the Ask for that skill's script alone.
        let skill = Id::new();
        assert!(rule_covers(
            &script_rule(skill, "collect.sh"),
            &ask_script(skill, "collect.sh")
        ));
        assert!(!rule_covers(
            &script_rule(skill, "collect.sh"),
            &ask_script(skill, "other.sh")
        ));
        assert!(!rule_covers(
            &script_rule(skill, "collect.sh"),
            &ask(neha_loop::tools::RUN_SKILL_SCRIPT, None, None)
        ));
    }

    #[test]
    fn a_server_rule_covers_only_its_own_server_and_tool() {
        let server = Id::new();
        let derived = super::DerivedRule {
            tool: "search".to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: Some(server),
            skill: None,
            script: None,
        };
        let mut own = ask("search", None, None);
        own.server = Some(server);
        assert!(rule_covers(&derived, &own));
        // An Ask rule that names no server is wider, so an Allow for one
        // server does not remove it.
        assert!(!rule_covers(&derived, &ask("search", None, None)));
        // Another server's Ask is another rule.
        let mut other = ask("search", None, None);
        other.server = Some(Id::new());
        assert!(!rule_covers(&derived, &other));
    }
}
