//! Answers one approval and records its consequences.

use super::*;

/// Answers an approval the acting User is shown.
pub(crate) async fn approval_decide(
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
    let management = view.reason == ApprovalReason::SpaceManagement;
    if management
        && lasting
        && neha_loop::tools::space_management_lasting_scope(&view.tool, &view.arguments).is_none()
    {
        return Err(ApiError::invalid_argument(
            "this Space management action only allows this one time",
        ));
    }
    let group = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let group = state.groups.contains_key(&view.chat);
        if group {
            if management {
                if !state.may_answer_space_management(view.bot, view.acting, account.id) {
                    return Err(ApiError::forbidden(
                        "only the acting User or the Bot's owner answers a Space management approval",
                    ));
                }
            } else if !state
                .group_role(view.chat, account.id)
                .is_some_and(|role| role.includes(GroupRole::Post))
            {
                return Err(ApiError::forbidden(
                    "only a Group writer answers an approval",
                ));
            }
        } else if view.acting != account.id {
            return Err(ApiError::forbidden(
                "only the User the Bot acts for answers an approval",
            ));
        }
        if management {
            if !state.may_answer_space_management(view.bot, view.acting, account.id) {
                return Err(ApiError::not_found("no such Approval"));
            }
        } else if !state.can_act_in_conversation(view.chat, view.bot, account.id) {
            return Err(ApiError::not_found("no such Approval"));
        }
        group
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
    // A Chat keeps its one User's Bot Access; a Group answers under its
    // Grants, and the Bot's own access is checked when it joins.
    if !group {
        // Taking the Bot's access away takes the right to answer what it
        // waits for, even a card the record still lists in that Chat.
        can_use_bot_or_not_found(context, view.bot, account.id)?;
    }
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
    // Global lock order: Bot admit, then Computer assignments. A move takes
    // both in this order, so the final Computer cannot change below.
    let _assignment = context.computer_assignments.lock().await;
    // The answer is recorded under the Bot's gate, so a stop that ended the
    // run first is seen here: a stopped run never resumes from an answer that
    // landed after it.
    let _gate = context.runs.gate(view.bot).await;
    let due = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if management {
            if !state.may_answer_space_management(view.bot, view.acting, account.id) {
                return Err(ApiError::not_found("no such Approval"));
            }
        } else if !state.can_act_in_conversation(view.chat, view.bot, account.id) {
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
    if lasting && view.path_style.is_none() {
        return Err(ApiError::invalid_argument(
            "this approval was recorded before path styles; allow this action once",
        ));
    }
    if lasting && view.lasting_scope.is_some() && view.lasting_scope_display.is_none() {
        return Err(ApiError::invalid_argument(
            "this approval was recorded before raw scopes; allow this action once",
        ));
    }
    let path_style = view.path_style.unwrap_or_default();
    if lasting && view.server.is_none() {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .bots
            .get(&view.bot)
            .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
        if bot.computer != view.computer {
            return Err(ApiError::invalid_argument(
                "the Bot moved to another Computer; this approval can only allow this action once",
            ));
        }
    }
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
        && !persistable_grant_for(folder, path_style)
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
        if access.path_style != path_style {
            return Err(ApiError::invalid_argument(
                "this Computer's path style changed, so the approval cannot become a lasting grant",
            ));
        }
    }
    // A lasting answer to the first screen use covers the whole screen
    // family, so it writes one Allow rule per screen tool it does not already
    // cover. Every other lasting answer writes one rule, and the decision
    // names it.
    let screen_rules: Option<Vec<(Id, Option<&'static str>)>> = if lasting
        && matches!(
            view.reason,
            ApprovalReason::FirstScreenUse | ApprovalReason::FirstAppControl
        ) {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        Some(screen_answer_rules(
            &state,
            view.bot,
            view.acting,
            (view.reason == ApprovalReason::FirstAppControl).then_some(view.computer),
        ))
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
                        "screen": view.reason == ApprovalReason::FirstScreenUse,
                        "app_computer": (view.reason == ApprovalReason::FirstAppControl).then_some(view.computer),
                    }),
                )
                .acting(view.acting),
            );
        }
    } else if let Some(rule) = lasting_rule {
        let derived = recorded_derived_rule(&view, path_style)?;
        ensure_lasting_target_exists(
            context.state,
            view.bot,
            view.acting,
            derived.server,
            derived.skill,
            derived.script.as_deref(),
        )?;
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
                .filter(|ask| rule_covers_for(&derived, ask, path_style))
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
            grants_with_for(&bot.grants, folder, path_style)?
        };
        result["grant"] = json!(folder);
        drafts.push(EventDraft::new(
            EventKind::BotUpdated,
            Author::User(view.acting),
            json!({"bot": view.bot, "grants": grants}),
        ));
    }
    let mut confirmation = None;
    if allow {
        let run = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.runs.get(&view.run).cloned()
        };
        if let Some(run) = run
            && let Some(task) = crate::commands::task_transition_for_run(
                context.state,
                &run,
                neha::record::TaskState::Claimed,
            )
        {
            drafts.insert(0, task);
        }
    }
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
        if let Some(task) = crate::commands::task_transition_for_run(
            context.state,
            &run,
            neha::record::TaskState::Failed,
        ) {
            drafts.push(task);
        }
        drafts.push(
            MessageDraft::bot_reply(
                view.bot,
                view.acting,
                run.chat,
                reply,
                text.to_owned(),
                run.id,
            )
            .into_draft(),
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
        confirmation = crate::commands::maybe_settle_legacy_command(
            run.settles_command,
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
        );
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

/// Refuses a lasting rule whose package component left while the card waited.
fn ensure_lasting_target_exists(
    state: &std::sync::Mutex<State>,
    bot: Id,
    acting: Id,
    server: Option<Id>,
    skill: Option<Id>,
    script: Option<&str>,
) -> Result<(), ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    if let Some(server) = server
        && !state
            .mcps_of(bot, acting)
            .iter()
            .any(|known| known.server == server)
    {
        return Err(ApiError::invalid_argument(
            "the approved MCP server is no longer available to this Bot",
        ));
    }
    if let Some(skill) = skill {
        let known = state
            .skills_of(bot)
            .into_iter()
            .find(|known| known.id == skill);
        if known.as_ref().is_none_or(|known| {
            script.is_some_and(|script| !known.scripts.iter().any(|known| known.name == script))
        }) {
            return Err(ApiError::invalid_argument(
                "the approved Skill or script is no longer available to this Bot",
            ));
        }
    }
    Ok(())
}
