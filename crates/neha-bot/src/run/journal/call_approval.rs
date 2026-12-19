//! Approval cards for MCP and Computer MCP tool calls.
//!
//! Decides whether one Model call to a server tool runs, waits for the
//! User, or is refused, and records the approval facts both flows share.

use neha::id::Id;
use neha::record::{
    ApprovalReason, ApprovalScope, Caution, EventKind, LocalExecutionPolicy, OutgoingDraftSpec,
    RuleEffect,
};
use neha_loop::{Decision, LoopError, RecordedCall as LoopCall};
use neha_record::state::RuleView;
use serde_json::json;

use crate::approval::{decisive_rule, mcp_tool_is_read_only, rule_specificity};
use crate::run::auto_review::ApprovalGate;

use super::approval;
use super::mcp::ExposedMcpTool;
use super::recorder::RunRecorder;

/// Finds the declaration for one MCP tool, accepting its bare name, a
/// server-qualified name, or a plugin-qualified name.
fn lookup_mcp_outgoing_draft(
    drafts: &std::collections::BTreeMap<String, OutgoingDraftSpec>,
    server_name: &str,
    plugin_name: &str,
    tool: &str,
) -> Option<OutgoingDraftSpec> {
    [
        tool.to_owned(),
        format!("{server_name}/{tool}"),
        format!("{server_name}.{tool}"),
        format!("{plugin_name}/{tool}"),
        format!("{plugin_name}.{tool}"),
    ]
    .into_iter()
    .find_map(|key| drafts.get(&key).cloned())
}

/// Adds the calls a step skipped before its card, and the handoff tag, to the
/// card's data when they say something a resume must read.
pub(super) fn add_approval_skips(
    data: &mut serde_json::Value,
    skipped: &[neha::record::SkippedCall],
    handoff: bool,
) {
    if !skipped.is_empty() {
        data["skipped"] = json!(skipped);
    }
    if handoff {
        data["handoff"] = json!(true);
    }
}

/// Returns one approved action with its edited outgoing draft applied.
///
/// The recorded approval carries the final draft values after the User's
/// answer; applying them to the original recorded call yields the effective
/// arguments the action starts and records with. A draft that no longer
/// matches its own tool call is refused instead of running unedited.
pub(super) fn allow_for_approval(
    approval: &neha_record::state::ApprovalView,
    call: &neha_loop::RecordedCall,
    mut dispatched: neha_loop::Dispatched,
) -> Result<neha_loop::Authorization, LoopError> {
    if let Some(draft) = &approval.outgoing_draft {
        let values = approval
            .decided_outgoing_draft
            .as_ref()
            .unwrap_or(&draft.values);
        let arguments = neha::record::apply_outgoing_draft_override(&call.arguments, draft, values)
            .map_err(LoopError::Record)?;
        dispatched.effective_arguments = Some(arguments);
    }
    Ok(neha_loop::Authorization::Allow(dispatched))
}

/// Decides one call of a tool an MCP server gives the Bot.
///
/// A read-only tool runs without a card unless an explicit Ask rule names it.
/// A write tool runs when a lasting Allow rule covers it, asks under such an
/// Ask rule, and otherwise asks its first-call card. An Allow rule another Bot
/// of the same acting User holds covers the same server and tool, so a trust
/// answer is never repeated Bot by Bot. The card names the server as the
/// action's target, because no Computer runs it.
pub(super) async fn approve_mcp(
    recorder: &mut RunRecorder<'_>,
    step: u32,
    call: &LoopCall,
    _action: Id,
    tool: &ExposedMcpTool,
    skipped: &[neha::record::SkippedCall],
    handoff: bool,
) -> Result<neha_loop::Authorization, LoopError> {
    let identity = neha_loop::McpIdentity {
        server: tool.server,
        tool: tool.tool.clone(),
    };
    let dispatched = neha_loop::Dispatched {
        script: None,
        mcp: Some(identity),
        computer: None,
        effective_arguments: None,
    };
    let (
        bot,
        chat,
        server_name,
        plugin_meta,
        matching,
        cross_allow,
        read_only,
        approval_mode,
        may_skip,
    ) = {
        let state = recorder
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&recorder.log.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
        let server = state
            .mcp(tool.server)
            .ok_or_else(|| LoopError::Record("the MCP server is no longer connected".to_owned()))?;
        let enabled = state
            .mcps_of(run.bot, recorder.log.acting)
            .iter()
            .any(|enabled| enabled.server == tool.server);
        // A User's lasting answer only travels between Bots of theirs. A Bot
        // someone else owns is not theirs to trust with this answer.
        let cross_bot_allowed = state.owned_bot(run.bot, recorder.log.acting).is_some();
        if !enabled {
            return Ok(neha_loop::Authorization::Refuse(
                "the MCP server is no longer enabled for this Bot".to_owned(),
            ));
        }
        if state.was_denied_in_run(
            recorder.log.run,
            &tool.tool,
            Some(tool.server),
            &call.arguments,
        ) {
            return Ok(neha_loop::Authorization::Refuse(
                "You already tried this action and the user denied it. Do not retry it.".to_owned(),
            ));
        }
        // A rule about a server's tool names the server and the tool; a rule
        // that names no server asks for every server's tool of that name.
        let matching: Vec<RuleView> = state
            .rules_of(run.bot)
            .into_iter()
            .filter(|rule| rule.user == recorder.log.acting && rule.tool == tool.tool)
            .filter(|rule| rule.server.is_none() || rule.server == Some(tool.server))
            .filter(|rule| {
                rule.command_prefix.is_none()
                    && rule.path_prefix.is_none()
                    && rule.skill.is_none()
                    && rule.script.is_none()
            })
            .cloned()
            .collect();
        // A User's lasting Allow rule about one server's tool covers every Bot
        // of theirs, because the Bot is already enabled for that server by its
        // owner. An Ask rule stays with the Bot it was written for.
        let cross_allow: Vec<RuleView> = state
            .rules
            .iter()
            .filter(|_| cross_bot_allowed)
            .filter(|rule| rule.bot != run.bot && rule.effect == RuleEffect::Allow)
            .filter(|rule| rule.user == recorder.log.acting)
            .filter(|rule| rule.server == Some(tool.server) && rule.tool == tool.tool)
            .filter(|rule| {
                rule.command_prefix.is_none()
                    && rule.path_prefix.is_none()
                    && rule.skill.is_none()
                    && rule.script.is_none()
            })
            .filter(|rule| state.owned_bot(rule.bot, recorder.log.acting).is_some())
            .cloned()
            .collect();
        let read_only =
            mcp_tool_is_read_only(&tool.tool, tool.read_only_hint, tool.destructive_hint);
        let approval_mode = state.approval_mode(recorder.log.acting);
        let may_skip = approval::minimal_prompts_may_skip(&state, run);
        let plugin_meta = server.plugin.map(|plugin| {
            state
                .plugins
                .iter()
                .find(|view| view.plugin == plugin)
                .map(|view| {
                    (
                        view.name.clone(),
                        view.mcp_outgoing_drafts.clone(),
                        view.mcp_outgoing_drafts_forced,
                    )
                })
        });
        (
            run.bot,
            run.chat,
            server.name.clone(),
            plugin_meta,
            matching,
            cross_allow,
            read_only,
            approval_mode,
            may_skip,
        )
    };
    let (outgoing_declared, outgoing_spec) = match plugin_meta {
        Some(Some((plugin_name, drafts, true))) => {
            let _ = (&plugin_name, &drafts);
            (true, None)
        }
        Some(Some((plugin_name, drafts, false))) => {
            let spec = lookup_mcp_outgoing_draft(&drafts, &server_name, &plugin_name, &tool.tool);
            let declared = spec.is_some();
            (declared, spec)
        }
        Some(None) => (true, None),
        None => (false, None),
    };
    let outgoing_draft = outgoing_spec.and_then(|spec| spec.draft_from_arguments(&call.arguments));
    let never_ask = approval_mode == neha::record::ApprovalMode::NeverAsk;
    let ask_rule = matching
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .max_by_key(|rule| rule_specificity(rule))
        .map(|rule| rule.rule);
    // A lasting Allow a User answered covers the call; a first-time call does
    // not. A tainted Run reviews a call no lasting answer covers, even when a
    // read-only tool would otherwise run.
    let trusted = match decisive_rule(&matching) {
        Some(Decision::Allow) => true,
        Some(Decision::Wait) => false,
        None => !cross_allow.is_empty(),
    };
    recorder.ensure_trusted_mcp_servers();
    let server_trusted = read_only && recorder.trusted_mcp.is_trusted(tool.server);
    // Minimal prompts skips a routine call only in an attended private Chat
    // where a person is watching and the User wrote no Ask rule or outgoing
    // draft. A Group or unattended Run keeps its first-call card.
    let mode_skips = never_ask && ask_rule.is_none() && may_skip;
    let mut allowed = if mode_skips {
        true
    } else if read_only {
        // A read-only call asks nothing unless the User tightened its tool.
        // The trusted-Server shortcut only skips a repeated Auto review; it
        // never overrides the User's explicit Ask.
        ask_rule.is_none()
    } else {
        // A Bot's own rules decide first: its explicit Ask is never overridden
        // by another Bot's Allow, even when that Allow is more specific. Only a
        // Bot with no rule at all falls back to its User's other Bots.
        trusted
    };
    if outgoing_declared {
        allowed = false;
    }
    let mut review_reason = None;
    let mut review_card = false;
    let would_ask = !allowed;
    // A tainted Run's first read from a new Server is review-only under Auto:
    // Standard runs reads directly, so no model or Error falls back to Allow.
    let tainted_untrusted = recorder.tainted && !trusted;
    // An Ask rule the User wrote stays their decision: neither a routine
    // review nor a tainted Run's review may answer it.
    let review_due = !outgoing_declared
        && approval_mode == neha::record::ApprovalMode::Auto
        && ask_rule.is_none()
        && !server_trusted
        && (would_ask || tainted_untrusted);
    if review_due {
        let deps = recorder.log.deps;
        let target =
            match crate::run::auto_review::effective_gate(Some(deps), recorder.log.acting).await {
                ApprovalGate::Auto(target) => Some(target),
                _ => None,
            };
        // Standard would run this call; only external taint raised the review.
        let review_only = !would_ask;
        if let Some(target) = target {
            let decision = crate::run::auto_review::review_call(
                deps,
                &recorder.log,
                recorder.reasoning_redactor,
                &target,
                recorder.meter.as_deref(),
                &tool.tool,
                Some(&server_name),
                &call.arguments,
            )
            .await?;
            match decision {
                crate::run::auto_review::ReviewDecision::Allow => {
                    // The review ran off the state read before the call. A User
                    // who added an Ask rule or changed the mode meanwhile wins
                    // over the stale answer, so recheck both before allowing.
                    let stale = recorder.log.state().read().map_or(true, |state| {
                        state.approval_mode(recorder.log.acting) != approval_mode
                            || state.rules_of(bot).iter().any(|rule| {
                                rule.user == recorder.log.acting
                                    && rule.tool == tool.tool
                                    && (rule.server.is_none() || rule.server == Some(tool.server))
                                    && rule.effect == RuleEffect::Ask
                            })
                    });
                    if stale {
                        allowed = false;
                        review_card = !would_ask;
                    } else {
                        allowed = true;
                    }
                }
                crate::run::auto_review::ReviewDecision::Ask { reason } => {
                    if review_only {
                        allowed = false;
                        review_card = true;
                    }
                    review_reason = reason;
                }
                crate::run::auto_review::ReviewDecision::Error => {
                    if review_only {
                        // Fall back to Standard: the read runs directly.
                        allowed = true;
                    } else {
                        // A consequential first write fails closed to its card.
                        allowed = false;
                    }
                }
            }
        } else if review_only {
            // No usable reviewer: Standard runs the read directly.
            allowed = true;
        }
    }
    if allowed {
        // The Server joins the trusted set only once a call to it succeeds:
        // a failed or timed-out call proves nothing about it.
        return Ok(neha_loop::Authorization::Allow(dispatched));
    }
    let (reason, rule) = match ask_rule {
        Some(rule) => (neha::record::ApprovalReason::Rule, Some(rule)),
        None if review_card => (neha::record::ApprovalReason::Review, None),
        None => (neha::record::ApprovalReason::FirstMcpCall, None),
    };
    let index = recorder.call_index(step, call)?;
    let approval = Id::new();
    let lasting_scope = (!review_card && !outgoing_declared)
        .then(|| json!({ "server": { "server": server_name } }));
    let mut data = json!({
        "approval": approval,
        "run": recorder.log.run,
        "bot": bot,
        "computer": tool.server,
        "chat": chat,
        "acting": recorder.log.acting,
        "action": _action,
        "index": index,
        "step": step,
        "call": call.call,
        "tool": tool.tool,
        "arguments": call.arguments,
        "summary": format!("{server_name}: {}", tool.tool),
        "reason": reason,
        "ambiguous": false,
        "server": tool.server,
        "skill": null,
        "script": null,
        "script_sha256": null,
        "rule": rule,
        "lasting_scope": lasting_scope,
        "lasting_scope_display": lasting_scope,
        "grant_folder": null,
        "cwd": null,
        "path_style": neha::folder::PathStyle::Posix,
        // A server names its own tools, so a tool called `shell` is the
        // server's tool, not the built-in one: the Space cannot judge what it
        // changes, and the card names no caution.
        "cautions": Vec::<Caution>::new(),
        "decision": recorder.log.decision(),
        "expires_at": recorder.log.expires_at().await?,
    });
    if let Some(reason) = review_reason {
        data["review_reason"] = json!(reason);
    }
    if let Some(draft) = outgoing_draft {
        data["outgoing_draft"] = json!(draft);
    }
    add_approval_skips(&mut data, skipped, handoff);
    let drafts = vec![recorder.log.bot_draft(EventKind::ApprovalRequested, data)];
    recorder.log.append(drafts).await?;

    Ok(neha_loop::Authorization::Wait(neha_loop::Dispatched {
        script: None,
        mcp: Some(neha_loop::McpIdentity {
            server: tool.server,
            tool: tool.tool.clone(),
        }),
        computer: None,
        effective_arguments: None,
    }))
}

/// Decides one call of a Computer-local MCP server's tool.
///
/// A Computer MCP server is the machine owner's own configuration, so its
/// call follows the Local Computer consent and execution policy plus the
/// User's plain rules for that tool name. Only the Computer's owner acting in
/// an attended Run may call it, and only while the machine's channel speaks
/// the Computer MCP version. A Local Computer's first use still asks the
/// owner's existing `FirstUseLocal` question once; an explicit Ask rule asks
/// every time; `AskEvery` asks per call unless Minimal prompts skips it; a
/// Run that already read external content asks before a non-read-only call no
/// Allow rule covers. Hosted Computers are the owner's container and need no
/// first-use card.
pub(super) async fn approve_computer_mcp(
    recorder: &mut RunRecorder<'_>,
    step: u32,
    call: &LoopCall,
    action: Id,
    tool: &ExposedMcpTool,
    skipped: &[neha::record::SkippedCall],
    handoff: bool,
) -> Result<neha_loop::Authorization, LoopError> {
    let Some(source) = &tool.computer else {
        return Ok(neha_loop::Authorization::Refuse(
            "this tool names no Computer MCP server".to_owned(),
        ));
    };
    let identity = neha_loop::McpIdentity {
        server: tool.server,
        tool: tool.tool.clone(),
    };
    let dispatched = neha_loop::Dispatched {
        script: None,
        mcp: Some(identity),
        computer: Some(source.computer),
        effective_arguments: None,
    };
    // Resolve cold external-taint evidence (evicted Subagent parent/turns or
    // consumed deliveries) outside the State lock before checking the boundary.
    let cold_outside = {
        let evidence = {
            let state = recorder
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state
                .runs
                .get(&recorder.log.run)
                .and_then(|run| crate::computer_access::cold_outside_taint(&state, run))
        };
        match evidence {
            Some(evidence) => Some(
                crate::computer_access::resolve_outside_taint(
                    &recorder.log.store().reader(),
                    &evidence,
                )
                .await,
            ),
            None => None,
        }
    };
    let (
        computer,
        chat,
        policy,
        first_use,
        solo,
        approval_mode,
        may_skip,
        ask_rule,
        trusted,
        read_only,
        external,
    ) = {
        let state = recorder
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&recorder.log.run)
            .cloned()
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
        let bot = state
            .bots
            .get(&run.bot)
            .cloned()
            .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?;
        if let Some(reason) = crate::computer_access::computer_mcp_refusal(
            &state,
            &run,
            &bot,
            recorder.log.acting,
            source.computer,
            recorder.log.links(),
        ) {
            return Ok(neha_loop::Authorization::Refuse(reason));
        }
        // A denied call stays denied for the rest of the Run. The card names
        // no Space server, so the denial was recorded under the tool alone;
        // also check the synthetic server in case a named card recorded it.
        if state.was_denied_in_run(recorder.log.run, &tool.tool, None, &call.arguments)
            || state.was_denied_in_run(
                recorder.log.run,
                &tool.tool,
                Some(tool.server),
                &call.arguments,
            )
        {
            return Ok(neha_loop::Authorization::Refuse(
                "You already tried this action and the user denied it. Do not retry it.".to_owned(),
            ));
        }
        let Some(view) = state.computers.get(&source.computer) else {
            return Ok(neha_loop::Authorization::Refuse(
                "the Computer is gone".to_owned(),
            ));
        };
        // Only a rule written for this synthetic Computer MCP server covers
        // its tool. A serverless rule names a built-in tool (or a Space MCP
        // server's tool), so it must not let a Computer MCP tool that happens
        // to be called `shell` or `app_act` through. Plain rules only: a
        // command, path, skill, or script restriction cannot describe an MCP
        // tool.
        let matching: Vec<RuleView> = state
            .rules_of(run.bot)
            .into_iter()
            .filter(|rule| rule.user == recorder.log.acting && rule.tool == tool.tool)
            .filter(|rule| rule.server == Some(tool.server))
            .filter(|rule| match rule.computer.or(rule.app_computer) {
                Some(covered) => covered == source.computer,
                None => true,
            })
            .filter(|rule| {
                rule.command_prefix.is_none()
                    && rule.path_prefix.is_none()
                    && rule.skill.is_none()
                    && rule.script.is_none()
            })
            .cloned()
            .collect();
        // Conservative tie-break: `decisive_rule` keeps an Ask on a tie.
        let rule_decision = decisive_rule(&matching);
        let trusted = matches!(rule_decision, Some(Decision::Allow));
        let ask_rule = match rule_decision {
            Some(Decision::Wait) => matching
                .iter()
                .filter(|rule| rule.effect == RuleEffect::Ask)
                .max_by_key(|rule| rule_specificity(rule))
                .map(|rule| rule.rule),
            Some(Decision::Allow) | None => None,
        };
        let read_only =
            mcp_tool_is_read_only(&tool.tool, tool.read_only_hint, tool.destructive_hint);
        let policy = state.effective_local_execution_policy(view);
        let first_use = view.kind == "local"
            && !state.first_use_allowed(run.bot, recorder.log.acting, source.computer)
            && !state.local_run_allowed(recorder.log.run);
        let solo = neha_record::state::StateAccess::is_solo_owner_container(
            &*state,
            run.chat,
            recorder.log.acting,
        );
        let approval_mode = state.approval_mode(recorder.log.acting);
        let may_skip = approval::minimal_prompts_may_skip(&state, &run);
        // The external level, not the aggregate one: reading this machine's
        // own shell, files, or screen never makes a later Computer MCP call
        // ask, while content from outside the Space's own Hosted and Local
        // machines is what Auto review checks.
        let external = recorder.external_taint
            || crate::computer_access::tainted_outside_computer_with_cold(
                &state,
                &run,
                cold_outside.as_ref(),
            );
        (
            view.clone(),
            run.chat,
            policy,
            first_use,
            solo,
            approval_mode,
            may_skip,
            ask_rule,
            trusted,
            read_only,
            external,
        )
    };
    let never_ask = approval_mode == neha::record::ApprovalMode::NeverAsk;
    let mode_skips = never_ask && may_skip;
    let local = computer.kind == "local";
    // Under `AskEvery`, a read-only call runs without a card: reading changes
    // nothing, and the User already chose the same policy that keeps writes
    // asking. A write offers the same tool scope a hand-written rule would.
    let ask_every =
        local && policy == LocalExecutionPolicy::AskEvery && !mode_skips && !read_only && !trusted;
    let allow_by_policy = matches!(
        policy,
        LocalExecutionPolicy::Allow | LocalExecutionPolicy::AskFirst
    ) || trusted;
    // Under Auto review only, an externally tainted non-read-only call the
    // machine's policy or rules would allow is reviewed silently: a reviewer
    // Allow or Error falls back to Standard and runs it; only an explicit Ask
    // keeps a human card. Standard and Minimal prompts skip this gate.
    let tainted_block = approval_mode == neha::record::ApprovalMode::Auto
        && local
        && external
        && !read_only
        && ask_rule.is_none()
        && allow_by_policy;
    let (mut reason, mut rule, mut lasting_scope, reviewable, review_only) =
        if let Some(rule) = ask_rule {
            (ApprovalReason::Rule, Some(rule), None, false, false)
        } else if local
            && first_use
            && (!solo || (policy == LocalExecutionPolicy::AskFirst && !mode_skips))
        {
            (
                ApprovalReason::FirstUseLocal,
                None,
                Some(ApprovalScope::LocalComputer {
                    computer: computer.id,
                }),
                false,
                false,
            )
        } else if tainted_block {
            (ApprovalReason::Review, None, None, true, true)
        } else if ask_every {
            (
                ApprovalReason::Rule,
                None,
                Some(ApprovalScope::Server {
                    server: format!("computer:{}", source.server),
                }),
                true,
                false,
            )
        } else {
            return Ok(neha_loop::Authorization::Allow(dispatched));
        };
    // Auto review may judge a tainted review-only card or a consequential
    // AskEvery card. A reviewer refusal leaves the card, with its sentence
    // attached; a review-only error or unavailable reviewer falls back to
    // Standard and runs the call, while a consequential card fails closed.
    let mut review_reason = None;
    if reviewable {
        let target = if approval_mode == neha::record::ApprovalMode::Auto {
            match crate::run::auto_review::effective_gate(
                Some(recorder.log.deps),
                recorder.log.acting,
            )
            .await
            {
                ApprovalGate::Auto(target) => Some(target),
                _ => None,
            }
        } else {
            None
        };
        if let Some(target) = target {
            let decision = crate::run::auto_review::review_call(
                recorder.log.deps,
                &recorder.log,
                recorder.reasoning_redactor,
                &target,
                recorder.meter.as_deref(),
                &tool.tool,
                Some(&source.server),
                &call.arguments,
            )
            .await?;
            match decision {
                crate::run::auto_review::ReviewDecision::Allow => {
                    // The review ran off the state read before the call. A User
                    // who tightened the mode, added an Ask rule, or left the
                    // owner's private conversation meanwhile wins over the stale
                    // answer: a refusal now refuses, a new Ask rule names the
                    // rule, and any other change keeps the human card.
                    let outcome = match recorder.log.state().read() {
                        Ok(state) => match (
                            state.runs.get(&recorder.log.run),
                            state.bots.get(&recorder.log.bot),
                        ) {
                            (Some(run), Some(bot)) => {
                                if let Some(refusal) = crate::computer_access::computer_mcp_refusal(
                                    &state,
                                    run,
                                    bot,
                                    recorder.log.acting,
                                    source.computer,
                                    recorder.log.links(),
                                ) {
                                    Err(refusal)
                                } else {
                                    let asked = state
                                        .rules_of(run.bot)
                                        .into_iter()
                                        .filter(|rule| {
                                            rule.user == recorder.log.acting
                                                && rule.tool == tool.tool
                                                && rule.server == Some(tool.server)
                                                && rule.effect == RuleEffect::Ask
                                                && rule.command_prefix.is_none()
                                                && rule.path_prefix.is_none()
                                                && rule.skill.is_none()
                                                && rule.script.is_none()
                                                && match rule.computer.or(rule.app_computer) {
                                                    Some(covered) => covered == source.computer,
                                                    None => true,
                                                }
                                        })
                                        .max_by_key(|rule| rule_specificity(rule))
                                        .map(|rule| rule.rule);
                                    let mode_changed =
                                        state.approval_mode(recorder.log.acting) != approval_mode;
                                    Ok((mode_changed, asked))
                                }
                            }
                            _ => Err("the Computer or its Run is gone".to_owned()),
                        },
                        // An unreadable state proves nothing: fall back to the card.
                        Err(_) => Ok((true, None)),
                    };
                    match outcome {
                        Ok((false, None)) => {
                            return Ok(neha_loop::Authorization::Allow(dispatched));
                        }
                        Ok((_, Some(ask))) => {
                            reason = ApprovalReason::Rule;
                            rule = Some(ask);
                            lasting_scope = None;
                        }
                        Ok((true, None)) => {}
                        Err(refusal) => {
                            return Ok(neha_loop::Authorization::Refuse(refusal));
                        }
                    }
                }
                crate::run::auto_review::ReviewDecision::Ask { reason } => {
                    review_reason = reason;
                }
                crate::run::auto_review::ReviewDecision::Error => {
                    if review_only {
                        return Ok(neha_loop::Authorization::Allow(dispatched));
                    }
                }
            }
        } else if review_only {
            return Ok(neha_loop::Authorization::Allow(dispatched));
        }
    }
    let index = recorder.call_index(step, call)?;
    let approval = Id::new();
    let mut data = json!({
        "approval": approval,
        "run": recorder.log.run,
        "bot": recorder.log.bot,
        "computer": computer.id,
        "chat": chat,
        "acting": recorder.log.acting,
        "action": action,
        "index": index,
        "step": step,
        "call": call.call,
        "tool": tool.tool,
        "arguments": call.arguments,
        "summary": format!("computer:{}: {}", source.server, tool.tool),
        "reason": reason,
        "ambiguous": false,
        // The synthetic server id keeps "Always allow" on this Computer MCP
        // tool from covering a built-in tool or another server's tool of the
        // same name, and lets the card be shown under `computer:<server>`.
        "server": tool.server,
        "skill": null,
        "script": null,
        "script_sha256": null,
        "rule": rule,
        "lasting_scope": lasting_scope,
        "lasting_scope_display": lasting_scope,
        "grant_folder": null,
        "cwd": null,
        "path_style": neha::folder::PathStyle::Posix,
        "cautions": Vec::<Caution>::new(),
        "decision": recorder.log.decision(),
        "expires_at": recorder.log.expires_at().await?,
    });
    if let Some(reason) = review_reason {
        data["review_reason"] = json!(reason);
    }
    add_approval_skips(&mut data, skipped, handoff);
    let drafts = vec![recorder.log.bot_draft(EventKind::ApprovalRequested, data)];
    recorder.log.append(drafts).await?;
    Ok(neha_loop::Authorization::Wait(dispatched))
}

#[cfg(test)]
mod mcp_outgoing_lookup_tests {
    use super::lookup_mcp_outgoing_draft;
    use neha::record::{OutgoingDraftKind, OutgoingDraftSpec};
    use std::collections::BTreeMap;

    #[test]
    fn a_persisted_declaration_resolves_by_bare_or_qualified_tool_name() {
        let spec = OutgoingDraftSpec {
            source: "fastmail".to_owned(),
            kind: OutgoingDraftKind::Email,
            flags: BTreeMap::new(),
            keys: BTreeMap::from([
                ("to".to_owned(), "to".to_owned()),
                ("subject".to_owned(), "subject".to_owned()),
                ("body".to_owned(), "body".to_owned()),
            ]),
            reply_link: None,
        };
        let drafts = BTreeMap::from([("send_email".to_owned(), spec.clone())]);
        assert_eq!(
            lookup_mcp_outgoing_draft(&drafts, "fastmail", "fastmail", "send_email"),
            Some(spec)
        );
        assert!(lookup_mcp_outgoing_draft(&drafts, "fastmail", "fastmail", "list_email").is_none());
    }
}
